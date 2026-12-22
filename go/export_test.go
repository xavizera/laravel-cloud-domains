package clouddomains

import "context"

var (
	ParseHostname = parseHostname
	StateFor      = stateFor
)

func SetEnvironment(ctx context.Context, id string) { From(ctx).config.Environment = id }

func Process(ctx context.Context, domain *Domain) error { return From(ctx).process(ctx, domain) }

func Poll(ctx context.Context) error { return From(ctx).poll(ctx) }
