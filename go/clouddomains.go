// Package clouddomains connects your customers' domains to your application on
// Laravel Cloud.
//
// Install it in laravel.Options, and list the models that own domains:
//
//	Packages: []laravel.Package{clouddomains.New()},
//	Morphs:   []any{models.Team{}},
//
// Then add a domain, show its DNSRecords to the customer, and resolve requests
// once it's active:
//
//	domain, err := clouddomains.Add(ctx, &team, "portal.example.com")
//	domain, err := clouddomains.Resolve(ctx, r.Hostname())
package clouddomains

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"net/url"
	"reflect"
	"slices"
	"strings"
	"uuid"

	laravel "go.laravel.com"
	"go.laravel.com/date"
	"go.laravel.com/db"
	"go.laravel.com/event"
	"go.laravel.com/model"
	"go.laravel.com/schedule"

	"github.com/xavizera/laravel-cloud-domains/go/internal/cloud"
	"github.com/xavizera/laravel-cloud-domains/go/migrations"
)

// The errors that a customer can cause. Their messages are fit to show.
var (
	ErrInvalidHostname     = errors.New("This is not a valid domain name.")
	ErrReservedHostname    = errors.New("This domain name is reserved.")
	ErrHostnameUnavailable = errors.New("This domain name is not available.")
)

// ErrNotConfigured means that a setting is missing. Check for it with
// errors.Is, because the errors that the package returns name the setting.
var ErrNotConfigured = errors.New("set LARAVEL_CLOUD_API_TOKEN and LARAVEL_CLOUD_ENVIRONMENT_ID")

// missingSettings names the settings that are missing.
type missingSettings string

func (m missingSettings) Error() string { return "set " + string(m) }

func (missingSettings) Is(target error) bool { return target == ErrNotConfigured }

// Config is the package's settings.
type Config struct {
	// Token is a Laravel Cloud API token. Limit it to one environment, and give
	// it only the permissions environment.view and environment_domain.create,
	// .edit, and .delete. LARAVEL_CLOUD_API_TOKEN sets it.
	Token string
	// Environment is the ID of the environment that serves your customers'
	// domains. LARAVEL_CLOUD_ENVIRONMENT_ID sets it. Without that, the package
	// looks for the ID of the environment it runs in, in LARAVEL_CLOUD_ENV_UUID.
	Environment string
	// Reserved lists hostnames that customers may not add. Use *.example.com to
	// reserve every subdomain. The host of APP_URL and every *.laravel.cloud
	// host are always reserved.
	Reserved []string
	// QueueConnection and Queue are where the package's jobs go, or empty for
	// your application's defaults. CLOUD_DOMAINS_QUEUE_CONNECTION and
	// CLOUD_DOMAINS_QUEUE set them.
	QueueConnection, Queue string
}

// CloudDomains is the package. Install it with laravel.Options.Packages.
type CloudDomains struct {
	configure []func(config *Config)
	config    Config
	reserved  []string
	cloud     cloud.API
}

// cloudHosts can never be a customer's domain.
const cloudHosts = "*.laravel.cloud"

// claimAttempts is how often to try adding a domain when it deadlocks.
const claimAttempts = 3

// New returns the package. Each configure function changes the settings that
// the package read from the environment.
func New(configure ...func(config *Config)) *CloudDomains {
	return &CloudDomains{configure: configure}
}

// Register installs the package in an application.
func (c *CloudDomains) Register(app *laravel.Registrar) error {
	env := app.Env()
	c.config = Config{
		Token:           env.String("LARAVEL_CLOUD_API_TOKEN"),
		Environment:     env.String("LARAVEL_CLOUD_ENVIRONMENT_ID", env.String("LARAVEL_CLOUD_ENV_UUID")),
		QueueConnection: env.String("CLOUD_DOMAINS_QUEUE_CONNECTION"),
		Queue:           env.String("CLOUD_DOMAINS_QUEUE"),
	}
	for _, change := range c.configure {
		change(&c.config)
	}
	if strings.TrimSpace(c.config.Token) == "" {
		c.config.Token = ""
	}
	if strings.TrimSpace(c.config.Environment) == "" {
		c.config.Environment = ""
	}

	c.reserved = append([]string{cloudHosts}, c.config.Reserved...)
	if app, err := url.Parse(app.Config().App.URL); err == nil && app.Hostname() != "" {
		c.reserved = append(c.reserved, app.Hostname())
	}
	c.cloud = cloud.NewClient(c.config.Token)

	app.Services(c)
	app.Migrations(migrations.All...)
	app.Jobs(processDomain{}, refreshDomain{}, pollDomains{}, wakeDomains{})
	app.Commands(&syncCommand{domains: c}, &statusCommand{domains: c}, &pruneCommand{domains: c})
	app.Schedule(func(_ context.Context, s *schedule.Schedule) {
		s.Call("cloud-domains:sync", c.sync).Hourly()
	})

	return nil
}

// From returns the package that ctx's application installed.
func From(ctx context.Context) *CloudDomains { return laravel.ServicesOf[*CloudDomains](ctx) }

// Fake replaces Laravel Cloud, and returns the steps that a worker would run.
// It's for the clouddomainstest package, which your tests should use instead.
func (c *CloudDomains) Fake(api cloud.API) (process func(context.Context, *Domain) error, poll func(context.Context) error) {
	c.cloud = api
	if c.config.Token == "" {
		c.config.Token = "fake"
	}
	if c.config.Environment == "" {
		c.config.Environment = "fake"
	}

	return c.process, c.poll
}

// Add adds a hostname for a saved owner and queues its setup, or returns the
// domain if the owner already has it. The first owner to add a hostname holds
// it until they remove it.
//
// It returns ErrInvalidHostname, ErrReservedHostname, or ErrHostnameUnavailable
// for a hostname that the owner can't have.
func Add[T any, P interface {
	*T
	Owner
}](ctx context.Context, owner P, hostname string) (*Domain, error) {
	return AddWith(ctx, owner, hostname, Options{})
}

// AddWith is [Add] with options. If the owner already has the domain, it
// returns that one as it is, even if its options differ.
//
// It also returns ErrInvalidHostname, ErrReservedHostname, or
// ErrHostnameUnavailable if the options would connect a name that the owner
// can't have.
func AddWith[T any, P interface {
	*T
	Owner
}](ctx context.Context, owner P, hostname string, options Options) (*Domain, error) {
	ownerType, ownerID := identify((*T)(owner))
	if ownerID == "" {
		return nil, errors.New("clouddomains: save the owner before you add a domain")
	}

	return From(ctx).add(ctx, ownerType, ownerID, hostname, options)
}

// For returns a query of an owner's domains:
//
//	domains, err := clouddomains.For(&team).OrderBy("hostname").Get(ctx)
func For[T any, P interface {
	*T
	Owner
}](owner P) *model.Builder[Domain] {
	ownerType, ownerID := identify((*T)(owner))

	return model.Query[Domain]().WhereEq("owner_type", ownerType).WhereEq("owner_id", ownerID)
}

// identify returns an empty ID for an owner that isn't saved.
func identify[T any](owner *T) (ownerType, ownerID string) {
	key := model.Keys([]T{*owner})[0]
	if reflect.ValueOf(key).IsZero() {
		return model.MorphName[T](), ""
	}

	return model.MorphName[T](), fmt.Sprint(key)
}

// Resolve returns the active or pre-verified domain for a request's host with
// its Owner loaded, or nil if there is none. A domain with a WWWRedirect also
// matches www. before its hostname, and a Wildcard the names one label below
// it, unless they have a domain of their own. It reads only the database, and
// not even that for *.laravel.cloud.
func Resolve(ctx context.Context, hostname string) (*Domain, error) {
	// The other reserved hostnames still need the query, because one may have
	// connected before it was reserved.
	hostname, err := parseHostname(hostname, []string{cloudHosts})
	if err != nil {
		return nil, nil
	}

	_, parent, _ := strings.Cut(hostname, ".")
	domains, err := model.Query[Domain]().
		With("owner").
		WhereIn("hostname", []string{hostname, parent}).
		WhereIn("state", []State{StateActive, StatePreVerified}).
		Get(ctx)
	if err != nil {
		return nil, err
	}

	for _, matches := range []func(Domain) bool{
		func(d Domain) bool { return d.Hostname == hostname },
		func(d Domain) bool { return d.www() == hostname },
		func(d Domain) bool { return d.Hostname == parent && d.Wildcard },
	} {
		if i := slices.IndexFunc(domains, matches); i >= 0 {
			if domains[i].Owner == nil {
				// The next match may belong to somebody else.
				return nil, nil
			}

			return &domains[i], nil
		}
	}

	return nil, nil
}

// Verify queues a check of the domain, for when the customer asks for one. If
// its setup failed, this starts the setup again.
func Verify(ctx context.Context, domain *Domain) error {
	return From(ctx).requestCheck(ctx, domain)
}

// Remove stops resolving the domain now, and queues its removal from Laravel
// Cloud. The hostname is free again after that. Removing a domain twice is fine.
func Remove(ctx context.Context, domain *Domain) error {
	return From(ctx).requestRemoval(ctx, domain)
}

func (c *CloudDomains) configured() error {
	var missing []string
	if c.config.Token == "" {
		missing = append(missing, "LARAVEL_CLOUD_API_TOKEN")
	}
	if c.config.Environment == "" {
		missing = append(missing, "LARAVEL_CLOUD_ENVIRONMENT_ID")
	}
	if len(missing) == 0 {
		return nil
	}

	return missingSettings(strings.Join(missing, " and "))
}

func (c *CloudDomains) add(ctx context.Context, ownerType, ownerID, hostname string, options Options) (*Domain, error) {
	hostname, err := parseHostname(hostname, c.reserved)
	if err != nil {
		return nil, err
	}
	if err := checkOptions(hostname, options, c.reserved); err != nil {
		return nil, err
	}
	if err := c.configured(); err != nil {
		return nil, err
	}

	added := Domain{
		ID:           uuid.NewV7(),
		OwnerType:    ownerType,
		OwnerID:      ownerID,
		Hostname:     hostname,
		ZeroDowntime: options.ZeroDowntime,
		Cloudflare:   cmp.Or(options.Cloudflare, CloudflareNone),
		Wildcard:     options.Wildcard,
	}
	if options.WWWRedirect != "" {
		added.WWWRedirect = &options.WWWRedirect
	}

	var domain Domain
	if err := db.TransactionWithAttempts(ctx, claimAttempts, func(ctx context.Context) error {
		var err error
		domain, err = c.claim(ctx, added)

		return err
	}); err != nil {
		return nil, err
	}
	if domain.ID != added.ID {
		// The owner already had it.
		return &domain, nil
	}

	if err := c.dispatch(ctx, processDomain{DomainID: domain.ID.String()}); err != nil {
		return &domain, err
	}

	return &domain, c.wakeFor(ctx, *domain.NextCheckAt)
}

// claim stores a domain, unless another one overlaps with it. It returns the
// one that the owner already has instead, if any. An error has to roll back
// ctx's transaction.
func (c *CloudDomains) claim(ctx context.Context, added Domain) (Domain, error) {
	// Adds take turns, because a unique index can't see an overlap. The upsert
	// locks the row whether or not it exists. Inserting it only if it's missing
	// would take a weaker lock on some databases, and could deadlock.
	if _, err := db.Table("cloud_domain_locks").Upsert(ctx, []db.Values{{"name": "add"}}, []string{"name"}, []string{"name"}); err != nil {
		return Domain{}, err
	}

	// A hostname that exists keeps its row. This locks it too, so that a removal
	// can't delete it before the read below.
	now := date.Now(ctx)
	if _, err := db.Table("cloud_domains").Upsert(ctx, []db.Values{{
		"id":             added.ID,
		"owner_type":     added.OwnerType,
		"owner_id":       added.OwnerID,
		"hostname":       added.Hostname,
		"zero_downtime":  added.ZeroDowntime,
		"cloudflare":     added.Cloudflare,
		"www_redirect":   added.WWWRedirect,
		"wildcard":       added.Wildcard,
		"state":          StateProvisioning,
		"environment_id": c.config.Environment,
		"attempt":        1,
		"next_check_at":  now,
		"created_at":     now,
		"updated_at":     now,
	}}, []string{"hostname"}, []string{"hostname"}); err != nil {
		return Domain{}, err
	}

	// These reads have to lock, because a database may otherwise answer from a
	// snapshot that is older than our turn. MySQL and MariaDB lock all that the
	// first one reads, so it needs only the index, and leaves the rows to jobs.
	names := append(parentsOf(added.Hostname), added.Hostname)
	if added.WWWRedirect != nil {
		names = append(names, added.www())
	}
	query := db.Table("cloud_domains").SharedLock().WhereIn("hostname", names)
	if added.Wildcard {
		query = query.OrWhere("hostname", "like", "%."+added.Hostname)
	}
	ids, err := query.Pluck[uuid.UUID](ctx, "id")
	if err != nil {
		return Domain{}, err
	}
	claims, err := model.Query[Domain]().SharedLock().WhereIn("id", ids).Get(ctx)
	if err != nil {
		return Domain{}, err
	}

	i := slices.IndexFunc(claims, func(d Domain) bool { return d.Hostname == added.Hostname })
	if i < 0 {
		return Domain{}, errors.New("clouddomains: the database didn't return the domain that was just added")
	}
	domain := claims[i]
	if domain.ID != added.ID {
		if domain.OwnerType != added.OwnerType || domain.OwnerID != added.OwnerID || domain.State == StateRemoving {
			return Domain{}, ErrHostnameUnavailable
		}

		return domain, nil
	}
	if slices.ContainsFunc(claims, func(d Domain) bool { return d.ID != domain.ID && domain.overlaps(&d) }) {
		return Domain{}, ErrHostnameUnavailable
	}

	return domain, event.Dispatch(ctx, model.Created[Domain]{Model: domain})
}
