package clouddomains

import (
	"context"
	"time"

	"go.laravel.com/db"
)

type (
	ProcessDomain = processDomain
	PollDomains   = pollDomains
	WakeDomains   = wakeDomains
)

var (
	ParseHostname = parseHostname
	StateFor      = stateFor
	Combine       = combine
)

func SetEnvironment(ctx context.Context, id string) { From(ctx).config.Environment = id }

func Environment(ctx context.Context) string { return From(ctx).config.Environment }

func WakeFor(ctx context.Context, due time.Time) error { return From(ctx).wakeFor(ctx, due) }

// Update makes a write that also announces DomainDeactivated and
// DomainNeedsAttention.
func Update(ctx context.Context, domain *Domain, changes db.Values) error {
	_, err := From(ctx).update(ctx, domain, changes, deactivated, needsAttention)

	return err
}

func Process(ctx context.Context, domain *Domain) error { return From(ctx).process(ctx, domain) }

func Poll(ctx context.Context) error { return From(ctx).poll(ctx) }
