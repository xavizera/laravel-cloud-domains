package clouddomains

import (
	"context"
	"time"

	"go.laravel.com/db"
	"go.laravel.com/model"
	"go.laravel.com/queue"
)

// Uniqueness only avoids repeated work here. The lifecycle keeps concurrent
// jobs correct without it, and the next sync picks up any job that is lost.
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
	pending := queue.Delay(0)
	if c.config.QueueConnection != "" {
		pending = pending.OnConnection(c.config.QueueConnection)
	}
	if c.config.Queue != "" {
		pending = pending.OnQueue(c.config.Queue)
	}
	_, err := pending.Dispatch(ctx, job)

	return err
}
