package clouddomains

import (
	"context"
	"slices"
	"strconv"
	"time"
	"uuid"

	"go.laravel.com/date"
	"go.laravel.com/db"
	"go.laravel.com/event"
	"go.laravel.com/model"

	"github.com/xavizera/laravel-cloud-domains/go/internal/cloud"
)

// The lifecycle follows shared/specifications/lifecycle.md.
//
// Network requests never run inside a transaction. Every write goes through
// update or drop, which lock the row and stop if another worker, or a removal,
// changed it since it was read. They report false when they stopped.

const (
	pendingInterval = 5 * time.Minute
	fastWindow      = 15 * time.Minute
	// These two end 5 minutes early. A check due a full hour after a job ran
	// would miss the hourly sync.
	activeInterval    = 24*time.Hour - 5*time.Minute
	operatorInterval  = 55 * time.Minute
	refusedInterval   = time.Minute
	refusedLimit      = 5 * time.Minute
	idempotencyWindow = 24 * time.Hour
)

var (
	processedStates = []State{StateProvisioning, StateRemoving}
	polledStates    = []State{StatePreVerifying, StatePreVerified, StatePendingDNS, StatePendingTLS, StateActive}
)

// newEvent makes the event to dispatch once a change commits.
type newEvent func(domain Domain) any

func preVerified(domain Domain) any    { return DomainPreVerified{Domain: domain} }
func activated(domain Domain) any      { return DomainActivated{Domain: domain} }
func deactivated(domain Domain) any    { return DomainDeactivated{Domain: domain} }
func needsAttention(domain Domain) any { return DomainNeedsAttention{Domain: domain} }
func needsOperator(domain Domain) any  { return DomainNeedsOperator{Domain: domain} }

func (c *CloudDomains) sync(ctx context.Context) error {
	_, err := c.dispatchDue(ctx)

	return err
}

// dispatchDue queues the checks that are due, and reports whether there were
// any.
func (c *CloudDomains) dispatchDue(ctx context.Context) (bool, error) {
	if err := c.configured(); err != nil {
		return false, err
	}

	ids, err := due(ctx, processedStates).OrderBy("next_check_at").Pluck[uuid.UUID](ctx, "id")
	if err != nil {
		return false, err
	}
	for _, id := range ids {
		if err := c.dispatch(ctx, processDomain{DomainID: id.String()}); err != nil {
			return false, err
		}
	}

	poll, err := due(ctx, polledStates).Exists(ctx)
	if err != nil || !poll {
		return len(ids) > 0, err
	}

	return true, c.dispatch(ctx, pollDomains{})
}

func (c *CloudDomains) requestCheck(ctx context.Context, domain *Domain) error {
	if err := model.Refresh(ctx, domain); err != nil {
		return err
	}
	if domain.pending() {
		return c.dispatch(ctx, refreshDomain{DomainID: domain.ID.String()})
	}

	changes := db.Values{"next_check_at": date.Now(ctx)}
	if domain.State == StateNeedsAttention {
		changes["state"] = StateProvisioning
		changes["reason"] = nil
	}
	if updated, err := c.update(ctx, domain, changes, nil); err != nil || !updated {
		return err
	}
	if domain.IsActive() {
		return c.dispatch(ctx, pollDomains{})
	}

	return c.dispatch(ctx, processDomain{DomainID: domain.ID.String()})
}

func (c *CloudDomains) requestRemoval(ctx context.Context, domain *Domain) error {
	found := false
	err := db.TransactionWithAttempts(ctx, 3, func(ctx context.Context) error {
		// The lock keeps other workers from changing the state before the
		// write, because removal must win.
		current, err := model.Query[Domain]().LockForUpdate().Find(ctx, domain.ID)
		found = err == nil
		if db.IsNotFound(err) {
			return nil
		}
		if err != nil {
			return err
		}

		var announce newEvent
		if current.IsActive() {
			announce = deactivated
		}
		if _, err := c.update(ctx, &current, db.Values{
			"state":         StateRemoving,
			"reason":        nil,
			"next_check_at": date.Now(ctx),
		}, announce); err != nil {
			return err
		}
		replace(domain, current)

		return nil
	})
	if err != nil || !found {
		return err
	}

	return c.dispatch(ctx, processDomain{DomainID: domain.ID.String()})
}

// prune removes the domains that never connected and haven't changed for a
// number of days, and returns how many.
func (c *CloudDomains) prune(ctx context.Context, days int) (int, error) {
	cutoff := date.Now(ctx).UTC().AddDate(0, 0, -days)
	eligible := func() *model.Builder[Domain] {
		return model.Query[Domain]().
			WhereEq("state", StateNeedsAttention).
			WhereNull("activated_at").
			WhereLe("updated_at", cutoff)
	}

	ids, err := eligible().Pluck[uuid.UUID](ctx, "id")
	if err != nil {
		return 0, err
	}
	removed := 0
	for _, id := range ids {
		found := false
		if err := db.TransactionWithAttempts(ctx, 3, func(ctx context.Context) error {
			// The customer may have started the setup again since the domain was selected.
			domain, err := eligible().LockForUpdate().Find(ctx, id)
			found = err == nil
			if db.IsNotFound(err) {
				return nil
			}
			if err != nil {
				return err
			}

			return c.requestRemoval(ctx, &domain)
		}); err != nil {
			return removed, err
		}
		if found {
			removed++
		}
	}

	return removed, nil
}

// process takes the next step of a domain that is waiting for this package.
func (c *CloudDomains) process(ctx context.Context, domain *Domain) error {
	if err := c.configured(); err != nil {
		return err
	}

	switch domain.State {
	case StateProvisioning:
		return c.provision(ctx, domain)
	case StateRemoving:
		return c.cleanUp(ctx, domain)
	default:
		return nil
	}
}

// refresh asks Laravel Cloud to check a domain now, because the customer asked.
func (c *CloudDomains) refresh(ctx context.Context, domain *Domain) error {
	if err := c.configured(); err != nil {
		return err
	}
	if domain.CloudID == nil || !domain.pending() {
		return nil
	}
	if changed, err := c.environmentChanged(ctx, domain); err != nil || changed {
		return err
	}

	result := c.cloud.Verify(ctx, *domain.CloudID)
	if found := result.Domain(); found != nil {
		return c.apply(ctx, domain, *found)
	}
	if result.Action == cloud.Operator {
		return c.stop(ctx, domain, operatorError(result))
	}

	return nil
}

// poll reads the status of every domain that is due, with as few requests as
// possible.
func (c *CloudDomains) poll(ctx context.Context) error {
	if err := c.configured(); err != nil {
		return err
	}

	all, err := due(ctx, polledStates).WhereNotNull("cloud_id").Get(ctx)
	if err != nil {
		return err
	}
	domains := all[:0]
	for _, domain := range all {
		changed, err := c.environmentChanged(ctx, &domain)
		if err != nil {
			return err
		}
		if !changed {
			domains = append(domains, domain)
		}
	}
	if len(domains) == 0 {
		return nil
	}

	list := c.cloud.List(ctx, c.config.Environment)
	for i := range domains {
		domain := &domains[i]
		if list.Action != cloud.OK {
			err = c.postpone(ctx, domain, list)
		} else if found := list.FindByID(*domain.CloudID); found == nil {
			err = c.confirmMissing(ctx, domain)
		} else if domain.State == StatePreVerifying || domain.WWWRedirect != nil || domain.Wildcard {
			err = c.lookUp(ctx, domain)
		} else {
			err = c.apply(ctx, domain, *found)
		}
		if err != nil {
			return err
		}
	}

	return nil
}

func (c *CloudDomains) provision(ctx context.Context, domain *Domain) error {
	if changed, err := c.environmentChanged(ctx, domain); err != nil || changed {
		return err
	}

	if domain.CloudID != nil {
		// A Cloud domain that is still here failed, and is replaced by a new one.
		if deleted, err := c.deleteFromCloud(ctx, domain); err != nil || !deleted {
			return err
		}
		if updated, err := c.update(ctx, domain, db.Values{
			"cloud_id":        nil,
			"attempt":         domain.Attempt + 1,
			"create_sent_at":  nil,
			"dns_records":     nil,
			"hostname_status": nil,
			"ssl_status":      nil,
			"origin_status":   nil,
		}, nil); err != nil || !updated {
			return err
		}
	} else if createIsTooOldToRepeat(ctx, domain) {
		if absent, err := c.nothingWasCreated(ctx, domain); err != nil || !absent {
			return err
		}
		if updated, err := c.update(ctx, domain, db.Values{
			"attempt":        domain.Attempt + 1,
			"create_sent_at": nil,
		}, nil); err != nil || !updated {
			return err
		}
	}

	result, sent, err := c.create(ctx, domain)
	if err != nil || !sent {
		return err
	}

	if created := result.Domain(); created != nil {
		state := StatePendingDNS
		if domain.ZeroDowntime {
			state = StatePreVerifying
		}
		if updated, err := c.update(ctx, domain, db.Values{
			"state":             state,
			"cloud_id":          created.ID,
			"dns_records":       dnsRecords(everyName(domain, *created).Records, !domain.ZeroDowntime),
			"create_refused_at": nil,
			"operator_error":    nil,
			"next_check_at":     date.Now(ctx),
		}, nil); err != nil || !updated {
			return err
		}

		return c.dispatch(ctx, pollDomains{})
	}
	if result.Action == cloud.RetryLimited {
		return c.hostnameRefused(ctx, domain)
	}

	return c.postpone(ctx, domain, result)
}

func (c *CloudDomains) hostnameRefused(ctx context.Context, domain *Domain) error {
	now := date.Now(ctx)
	since := now
	if domain.CreateRefusedAt != nil {
		since = *domain.CreateRefusedAt
	}

	if since.Add(refusedLimit).After(now) {
		_, err := c.update(ctx, domain, db.Values{
			"create_refused_at": since,
			"operator_error":    nil,
			"next_check_at":     now.Add(refusedInterval),
		}, nil)

		return err
	}

	_, err := c.update(ctx, domain, db.Values{
		"state":             StateNeedsAttention,
		"reason":            ReasonHostnameUnavailable,
		"create_refused_at": nil,
		"operator_error":    nil,
		"next_check_at":     nil,
	}, needsAttention)

	return err
}

func (c *CloudDomains) cleanUp(ctx context.Context, domain *Domain) error {
	if domain.CloudID == nil && domain.CreateSentAt == nil {
		return c.drop(ctx, domain)
	}
	if changed, err := c.environmentChanged(ctx, domain); err != nil || changed {
		return err
	}

	if domain.CloudID == nil {
		if createIsTooOldToRepeat(ctx, domain) {
			if absent, err := c.nothingWasCreated(ctx, domain); err != nil || !absent {
				return err
			}

			return c.drop(ctx, domain)
		}

		// Repeating the create with the same key tells us which domain it made, if any.
		result, sent, err := c.create(ctx, domain)
		if err != nil || !sent {
			return err
		}
		if result.Action == cloud.RetryLimited {
			return c.drop(ctx, domain)
		}
		created := result.Domain()
		if created == nil {
			return c.postpone(ctx, domain, result)
		}
		if updated, err := c.update(ctx, domain, db.Values{"cloud_id": created.ID}, nil); err != nil || !updated {
			return err
		}
	}

	if deleted, err := c.deleteFromCloud(ctx, domain); err != nil || !deleted {
		return err
	}

	return c.drop(ctx, domain)
}

// create sends the create request of the domain's current attempt. It reports
// false if the domain changed meanwhile.
func (c *CloudDomains) create(ctx context.Context, domain *Domain) (cloud.Result, bool, error) {
	sentBefore := domain.CreateSentAt

	// Record the request before sending it, so a crash can't hide a domain that it created.
	if sentBefore == nil {
		if updated, err := c.update(ctx, domain, db.Values{"create_sent_at": date.Now(ctx)}, nil); err != nil || !updated {
			return cloud.Result{}, false, err
		}
	}

	key := domain.ID.String() + "-" + strconv.Itoa(domain.Attempt)
	result := c.cloud.Create(ctx, domain.EnvironmentID, cloud.NewDomain{
		Hostname:     domain.Hostname,
		ZeroDowntime: domain.ZeroDowntime,
		Cloudflare:   string(domain.Cloudflare),
		WWWRedirect:  (*string)(domain.WWWRedirect),
		Wildcard:     domain.Wildcard,
	}, key)

	switch result.Action {
	case cloud.Find:
		list := c.cloud.List(ctx, domain.EnvironmentID)
		if list.Action != cloud.OK {
			return list, true, nil
		}
		if found := list.FindByName(domain.Hostname); found != nil {
			return cloud.Result{Action: cloud.OK, Domains: []cloud.Domain{*found}}, true, nil
		}

		return cloud.Result{Action: cloud.Retry}, true, nil
	case cloud.Operator, cloud.RetryLimited:
		// Laravel Cloud answered that this request created nothing.
		if result.Action == cloud.RetryLimited {
			sentBefore = nil
		}
		updated, err := c.update(ctx, domain, db.Values{"create_sent_at": sentBefore}, nil)

		return result, updated, err
	default:
		return result, true, nil
	}
}

func createIsTooOldToRepeat(ctx context.Context, domain *Domain) bool {
	return domain.CreateSentAt != nil && !domain.CreateSentAt.Add(idempotencyWindow).After(date.Now(ctx))
}

// nothingWasCreated reports that an old create request with an unknown result
// made nothing.
func (c *CloudDomains) nothingWasCreated(ctx context.Context, domain *Domain) (bool, error) {
	list := c.cloud.List(ctx, domain.EnvironmentID)
	if list.Action != cloud.OK {
		return false, c.postpone(ctx, domain, list)
	}
	if list.FindByName(domain.Hostname) == nil {
		return true, nil
	}

	return false, c.stop(ctx, domain, OperatorErrorCreateUnconfirmed)
}

// deleteFromCloud deletes the domain that this claim created, and reports
// whether it is confirmed gone.
func (c *CloudDomains) deleteFromCloud(ctx context.Context, domain *Domain) (bool, error) {
	result := c.cloud.Delete(ctx, *domain.CloudID)

	if result.Action == cloud.ConfirmMissing {
		result = c.cloud.List(ctx, domain.EnvironmentID)
		if result.Action == cloud.OK && result.FindByID(*domain.CloudID) != nil {
			result = cloud.Result{Action: cloud.Retry}
		}
	}
	if result.Action == cloud.OK {
		return true, nil
	}

	return false, c.postpone(ctx, domain, result)
}

// lookUp gets a domain that is in the list, because the list has neither its
// stage nor the statuses of its other names. If the domain isn't found, the two
// answers disagree and confirm nothing.
func (c *CloudDomains) lookUp(ctx context.Context, domain *Domain) error {
	result := c.cloud.Get(ctx, *domain.CloudID)
	if found := result.Domain(); found != nil {
		return c.apply(ctx, domain, *found)
	}

	return c.postpone(ctx, domain, result)
}

// confirmMissing gets a domain that is missing from the list, because pages can
// shift between requests.
func (c *CloudDomains) confirmMissing(ctx context.Context, domain *Domain) error {
	result := c.cloud.Get(ctx, *domain.CloudID)
	if found := result.Domain(); found != nil {
		return c.apply(ctx, domain, *found)
	}
	if result.Action == cloud.ConfirmMissing {
		return c.markAsGone(ctx, domain)
	}

	return c.postpone(ctx, domain, result)
}

// markAsGone records that Laravel Cloud confirmed that a domain is gone, so it
// has no statuses.
func (c *CloudDomains) markAsGone(ctx context.Context, domain *Domain) error {
	var stopped newEvent
	if domain.IsActive() {
		stopped = deactivated
	}
	_, err := c.update(ctx, domain, db.Values{
		"state":           StateNeedsAttention,
		"reason":          ReasonSetupFailed,
		"hostname_status": nil,
		"ssl_status":      nil,
		"origin_status":   nil,
		"operator_error":  nil,
		"checked_at":      date.Now(ctx),
		"next_check_at":   nil,
	}, stopped, needsAttention)

	return err
}

// apply records what Laravel Cloud says about a domain.
func (c *CloudDomains) apply(ctx context.Context, domain *Domain, found cloud.Domain) error {
	now := date.Now(ctx)
	host := everyName(domain, found)
	state, reason := stateFor(host.HostnameStatus, host.SSLStatus, host.OriginStatus)
	if domain.preVerification() && state != StateActive && state != StateNeedsAttention {
		state = domain.State
		if state == StatePreVerifying && found.Stage == "origin" && is(host.SSLStatus, "verified") {
			state = StatePreVerified
		}
	}

	changes := db.Values{
		"hostname_status": host.HostnameStatus,
		"ssl_status":      host.SSLStatus,
		"origin_status":   host.OriginStatus,
		"operator_error":  nil,
		"checked_at":      now,
	}
	if host.Records != nil {
		// Nobody should switch their DNS before the domain is pre-verified.
		tooEarly := domain.State == StatePreVerifying && state != StatePreVerified && state != StateActive
		changes["dns_records"] = dnsRecords(host.Records, !tooEarly)
	}

	var announce newEvent

	if domain.IsActive() {
		// Losing readiness doesn't change who holds the hostname, so an active
		// domain keeps resolving.
		changes["reason"] = nil
		changes["next_check_at"] = now.Add(activeInterval)
		if state != StateActive {
			changes["reason"] = ReasonNotReady
			announce = needsAttention
		}
		_, err := c.update(ctx, domain, changes, announce)

		return err
	}

	changes["state"] = state
	changes["reason"] = reason
	switch state {
	case StateActive:
		changes["activated_at"] = now
		changes["next_check_at"] = now.Add(activeInterval)
		announce = activated
	case StateNeedsAttention:
		changes["next_check_at"] = nil
		announce = needsAttention
	default:
		changes["next_check_at"] = nextPendingCheck(domain, now)
		if state == StatePreVerified && domain.State != StatePreVerified {
			announce = preVerified
		}
	}
	_, err := c.update(ctx, domain, changes, announce)

	return err
}

// everyName combines what Laravel Cloud says about each name that the domain
// asked for. A name that is missing from the answer has no statuses, so it isn't
// verified.
func everyName(domain *Domain, found cloud.Domain) cloud.Host {
	all := found.Host
	add := func(name cloud.Host) {
		all.HostnameStatus = combine(all.HostnameStatus, name.HostnameStatus)
		all.SSLStatus = combine(all.SSLStatus, name.SSLStatus)
		all.OriginStatus = combine(all.OriginStatus, name.OriginStatus)
		if all.Records != nil {
			all.Records = slices.Concat(all.Records, name.Records)
		}
	}
	if domain.WWWRedirect != nil {
		add(found.WWW)
	}
	if domain.Wildcard {
		add(found.Wildcard)
	}

	return all
}

// combine returns the status that matters most, and the first one if both
// matter as much.
func combine(first, second *string) *string {
	if stopped(first) || !stopped(second) && !is(first, "verified") {
		return first
	}

	return second
}

// dnsRecords lists every record once, because the names of a domain can share
// one.
func dnsRecords(records []cloud.Record, withOrigin bool) DNSRecords {
	converted := DNSRecords{}
	for _, record := range records {
		repeated := slices.ContainsFunc(converted, func(r DNSRecord) bool {
			return r.Type == record.Type && r.Name == record.Name && r.Value == record.Value
		})
		if !repeated && (withOrigin || record.Purpose != "origin") {
			converted = append(converted, DNSRecord(record))
		}
	}

	return converted
}

func is(status *string, value string) bool { return status != nil && *status == value }

func stopped(status *string) bool { return is(status, "failed") || is(status, "disabled") }

// stateFor decides the state that a set of provider statuses leads to. Values
// we don't know never activate a domain.
func stateFor(hostname, ssl, origin *string) (State, *Reason) {
	switch {
	case is(hostname, "verified") && is(ssl, "verified") && is(origin, "verified"):
		return StateActive, nil
	case stopped(hostname) || stopped(ssl) || stopped(origin):
		return StateNeedsAttention, new(ReasonSetupFailed)
	case is(hostname, "verified") && is(origin, "verified"):
		return StatePendingTLS, nil
	default:
		return StatePendingDNS, nil
	}
}

// nextPendingCheck checks a new setup every minute, because most customers
// publish their records right away.
func nextPendingCheck(domain *Domain, now time.Time) time.Time {
	if domain.CreateSentAt != nil && domain.CreateSentAt.Add(fastWindow).After(now) {
		// Wakes run at the start of a minute, so a full minute from now would miss the next one.
		return now.Truncate(time.Minute).Add(time.Minute)
	}

	return now.Add(pendingInterval)
}

func (c *CloudDomains) postpone(ctx context.Context, domain *Domain, result cloud.Result) error {
	switch result.Action {
	case cloud.PaginationLimit, cloud.Operator:
		return c.stop(ctx, domain, operatorError(result))
	}

	_, err := c.update(ctx, domain, db.Values{
		"next_check_at": date.Now(ctx).Add(max(pendingInterval, result.RetryAfter)),
	}, nil)

	return err
}

func (c *CloudDomains) stop(ctx context.Context, domain *Domain, problem OperatorError) error {
	_, err := c.update(ctx, domain, db.Values{
		"operator_error": problem,
		"next_check_at":  date.Now(ctx).Add(operatorInterval),
	}, nil)

	return err
}

func operatorError(result cloud.Result) OperatorError {
	switch {
	case result.Action == cloud.PaginationLimit:
		return OperatorErrorPaginationLimitExceeded
	case result.Status == 401, result.Status == 403:
		return OperatorErrorUnauthorized
	case result.Status == 404:
		return OperatorErrorEnvironmentUnavailable
	default:
		return OperatorErrorRequestRejected
	}
}

func (c *CloudDomains) environmentChanged(ctx context.Context, domain *Domain) (bool, error) {
	if domain.EnvironmentID == c.config.Environment {
		return false, nil
	}

	return true, c.stop(ctx, domain, OperatorErrorEnvironmentMismatch)
}

func due(ctx context.Context, in []State) *model.Builder[Domain] {
	return model.Query[Domain]().WhereIn("state", in).WhereLe("next_check_at", date.Now(ctx))
}

// update changes a domain, unless it changed since it was read.
func (c *CloudDomains) update(ctx context.Context, domain *Domain, changes db.Values, announce ...newEvent) (bool, error) {
	var updated Domain
	ok, err := locked(ctx, domain, func(ctx context.Context, current *Domain) error {
		wasNotReady := current.notReady()
		var knownProblem OperatorError
		if current.OperatorError != nil {
			knownProblem = *current.OperatorError
		}
		if err := model.Update(ctx, current, changes); err != nil {
			return err
		}
		updated = *current

		var events []newEvent
		if !wasNotReady || !updated.notReady() {
			// Otherwise, this loss of readiness was already reported.
			events = append(events, announce...)
		}
		if updated.OperatorError != nil && *updated.OperatorError != knownProblem {
			events = append(events, needsOperator)
		}
		for _, newEvent := range events {
			if newEvent == nil {
				continue
			}
			if err := event.Dispatch(ctx, newEvent(updated)); err != nil {
				return err
			}
		}

		// After the events, because the sync connection runs the wake right away.
		if next, ok := changes["next_check_at"].(time.Time); ok {
			return c.wakeFor(ctx, next)
		}

		return nil
	})
	if ok {
		replace(domain, updated)
	}

	return ok, err
}

// drop forgets a domain, unless it changed since it was read.
func (c *CloudDomains) drop(ctx context.Context, domain *Domain) error {
	_, err := locked(ctx, domain, func(ctx context.Context, current *Domain) error {
		if err := model.Delete(ctx, current); err != nil {
			return err
		}

		return event.Dispatch(ctx, DomainRemoved{
			ID:        current.ID,
			Hostname:  current.Hostname,
			OwnerType: current.OwnerType,
			OwnerID:   current.OwnerID,
		})
	})

	return err
}

func locked(ctx context.Context, domain *Domain, change func(ctx context.Context, current *Domain) error) (bool, error) {
	ok := false
	err := db.TransactionWithAttempts(ctx, 3, func(ctx context.Context) error {
		ok = false
		current, err := model.Query[Domain]().LockForUpdate().Find(ctx, domain.ID)
		if db.IsNotFound(err) {
			return nil
		}
		if err != nil {
			return err
		}
		if current.State != domain.State || current.Attempt != domain.Attempt {
			return nil
		}
		ok = true

		return change(ctx, &current)
	})

	return ok && err == nil, err
}

// replace copies a row that was read again, and keeps the loaded owner.
func replace(domain *Domain, row Domain) {
	row.Owner = domain.Owner
	*domain = row
}
