package clouddomains

import (
	"context"
	"strconv"
	"time"

	"go.laravel.com/date"
	"go.laravel.com/db"
	"go.laravel.com/model"
	"go.laravel.com/queue"
)

// Uniqueness only avoids repeated work here. The lifecycle keeps concurrent
// jobs correct without it, and the next wake or sync picks up any job that is
// lost.
var jobOptions = queue.Options{
	Tries:   3,
	Backoff: []time.Duration{10 * time.Second},
	// Below the 90 seconds after which queues hand a job to another worker.
	Timeout:   80 * time.Second,
	UniqueFor: 5 * time.Minute,
}

// processDomain takes the next step of a domain that waits for this package.
type processDomain struct{ DomainID string }

func (processDomain) JobName() string           { return "cloud-domains.process" }
func (processDomain) JobOptions() queue.Options { return jobOptions }
func (j processDomain) UniqueID() string        { return j.DomainID }

func (j processDomain) Handle(ctx context.Context) error {
	return handle(ctx, j.DomainID, From(ctx).process)
}

// refreshDomain asks Laravel Cloud to check a domain now.
type refreshDomain struct{ DomainID string }

func (refreshDomain) JobName() string           { return "cloud-domains.refresh" }
func (refreshDomain) JobOptions() queue.Options { return jobOptions }
func (j refreshDomain) UniqueID() string        { return j.DomainID }

func (j refreshDomain) Handle(ctx context.Context) error {
	return handle(ctx, j.DomainID, From(ctx).refresh)
}

// pollDomains reads the status of every domain that is due.
type pollDomains struct{}

func (pollDomains) JobName() string           { return "cloud-domains.poll" }
func (pollDomains) JobOptions() queue.Options { return jobOptions }

func (pollDomains) Handle(ctx context.Context) error {
	return From(ctx).poll(ctx)
}

// maxDelay is the longest delay that Amazon SQS accepts.
const maxDelay = 15 * time.Minute

// wakeDomains queues the checks that are due at the start of a minute. It holds
// its lock until it finishes, because a connection that ignores delays would
// otherwise run it inside itself.
type wakeDomains struct {
	// Minute is the Unix time at which the minute starts.
	Minute int64
}

func (wakeDomains) JobName() string { return "cloud-domains.wake" }
func (wakeDomains) JobOptions() queue.Options {
	options := jobOptions
	// Longer than the longest delay and every try together.
	options.UniqueFor = 20 * time.Minute

	return options
}
func (j wakeDomains) UniqueID() string { return strconv.FormatInt(j.Minute, 10) }

func (wakeDomains) Handle(ctx context.Context) error {
	c := From(ctx)
	if found, err := c.dispatchDue(ctx); err != nil || !found {
		return err
	}

	// A check is skipped while an earlier job for it still holds its lock, so look again.
	return c.wakeFor(ctx, date.Now(ctx))
}

// wakeFor queues a wake for a check that is due at the given time, unless that
// is too far away for a delayed job. The hourly sync finds those.
func (c *CloudDomains) wakeFor(ctx context.Context, due time.Time) error {
	return db.AfterCommit(ctx, func(ctx context.Context) error {
		now := date.Now(ctx)
		minute := now.Truncate(time.Minute).Add(time.Minute)
		if due.After(minute) {
			minute = due.Add(time.Minute - 1).Truncate(time.Minute)
		}

		// Some queues round delays, so a second more keeps the wake from running early.
		delay := minute.Add(time.Second).Sub(now)
		if delay > maxDelay {
			return nil
		}

		return c.dispatchAfter(ctx, delay, wakeDomains{Minute: minute.Unix()})
	})
}

func handle(ctx context.Context, id string, step func(context.Context, *Domain) error) error {
	domain, err := model.Find[Domain](ctx, id)
	if db.IsNotFound(err) {
		return nil
	}
	if err != nil {
		return err
	}

	return step(ctx, &domain)
}

func (c *CloudDomains) dispatch(ctx context.Context, job any) error {
	return c.dispatchAfter(ctx, 0, job)
}

func (c *CloudDomains) dispatchAfter(ctx context.Context, delay time.Duration, job any) error {
	pending := queue.Delay(delay)
	if c.config.QueueConnection != "" {
		pending = pending.OnConnection(c.config.QueueConnection)
	}
	if c.config.Queue != "" {
		pending = pending.OnQueue(c.config.Queue)
	}
	_, err := pending.Dispatch(ctx, job)

	return err
}
