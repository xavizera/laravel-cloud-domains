package clouddomains

import (
	"context"

	"go.laravel.com/web"
)

type customDomainKey struct{}

// ResolveCustomDomain is middleware that finds the domain for the request's
// host, as [Resolve] does. Read it with [CustomDomain]. It never blocks a
// request by itself, unless the database fails.
type ResolveCustomDomain struct{}

// Handle implements [web.Middleware].
func (ResolveCustomDomain) Handle(r *web.Request, next web.Next) *web.Response {
	domain, err := Resolve(r, r.Hostname())
	if err != nil {
		return web.Fail(err)
	}

	return next(r.WithContext(context.WithValue(r.Context(), customDomainKey{}, domain)))
}

// CustomDomain returns the domain that [ResolveCustomDomain] found for the
// request, with its Owner loaded, or nil if there is none.
func CustomDomain(ctx context.Context) *Domain {
	domain, _ := ctx.Value(customDomainKey{}).(*Domain)

	return domain
}
