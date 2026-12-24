// Package clouddomainstest replaces Laravel Cloud with a fake, so your tests
// can move domains through their real lifecycle without the network or a queue
// worker:
//
//	client := laraveltest.New(t, bootstrap.Options(), laraveltest.RefreshDatabase)
//	cloud := clouddomainstest.New(t, client)
//
//	domain, err := clouddomains.Add(client.Context(), &team, "portal.example.com")
//	cloud.Activate(domain)
package clouddomainstest

import (
	"context"
	"strconv"
	"strings"
	"sync"
	"testing"

	"go.laravel.com/date"
	"go.laravel.com/db"
	"go.laravel.com/model"

	clouddomains "github.com/xavizera/laravel-cloud-domains/go"
	"github.com/xavizera/laravel-cloud-domains/go/internal/cloud"
)

// Fake is Laravel Cloud, in memory. Its methods fail the test on an error, and
// update the domain that you pass them.
type Fake struct {
	t       testing.TB
	ctx     context.Context
	cloud   *memory
	process func(context.Context, *clouddomains.Domain) error
	poll    func(context.Context) error
}

// New installs a fake on the application that client tests. It also sets the
// API token and environment ID if your settings leave them out.
func New(t testing.TB, client interface{ Context() context.Context }) *Fake {
	t.Helper()

	f := &Fake{t: t, ctx: client.Context(), cloud: &memory{domains: map[string]cloud.Domain{}, keys: map[string]string{}}}
	f.process, f.poll = clouddomains.From(f.ctx).Fake(f.cloud)

	return f
}

// Provision creates the domain on the fake Laravel Cloud, so it has DNS records.
func (f *Fake) Provision(domain *clouddomains.Domain) {
	f.t.Helper()
	f.refresh(domain)

	if domain.State == clouddomains.StateProvisioning {
		f.check(f.process(f.ctx, domain))
		f.refresh(domain)
	}
}

// PreVerify verifies a zero downtime domain before its DNS switches, creating
// it first if needed.
func (f *Fake) PreVerify(domain *clouddomains.Domain) {
	f.t.Helper()
	if !domain.ZeroDowntime {
		f.t.Fatalf("clouddomainstest: %s isn't a zero downtime domain", domain.Hostname)
	}
	f.report(domain, "verified", "verified", "pending")
}

// Activate connects the domain, creating it first if needed.
func (f *Fake) Activate(domain *clouddomains.Domain) {
	f.t.Helper()
	f.report(domain, "verified", "verified", "verified")
}

// Fail makes Laravel Cloud give up on the domain.
func (f *Fake) Fail(domain *clouddomains.Domain) {
	f.t.Helper()
	f.report(domain, "failed", "failed", "failed")
}

// FinishRemoval finishes the removal of a domain.
func (f *Fake) FinishRemoval(domain *clouddomains.Domain) {
	f.t.Helper()

	current, err := model.Find[clouddomains.Domain](f.ctx, domain.ID)
	if db.IsNotFound(err) {
		return
	}
	f.check(err)
	if current.State == clouddomains.StateRemoving {
		f.check(f.process(f.ctx, &current))
	}
}

func (f *Fake) report(domain *clouddomains.Domain, hostname, ssl, origin string) {
	f.t.Helper()
	f.Provision(domain)

	if domain.CloudID == nil {
		return
	}
	f.cloud.put(*domain.CloudID, cloud.NewDomain{
		Hostname:     domain.Hostname,
		ZeroDowntime: domain.ZeroDowntime,
		Cloudflare:   string(domain.Cloudflare),
		WWWRedirect:  (*string)(domain.WWWRedirect),
		Wildcard:     domain.Wildcard,
	}, hostname, ssl, origin)

	_, err := model.Query[clouddomains.Domain]().
		WhereEq("id", domain.ID).
		WhereNotNull("next_check_at").
		Update(f.ctx, db.Values{"next_check_at": date.Now(f.ctx)})
	f.check(err)
	f.check(f.poll(f.ctx))
	f.refresh(domain)
}

func (f *Fake) refresh(domain *clouddomains.Domain) {
	f.t.Helper()
	f.check(model.Refresh(f.ctx, domain))
}

func (f *Fake) check(err error) {
	f.t.Helper()
	if err != nil {
		f.t.Fatalf("clouddomainstest: %v", err)
	}
}

type memory struct {
	mu      sync.Mutex
	domains map[string]cloud.Domain
	keys    map[string]string
}

func (m *memory) Create(_ context.Context, _ string, domain cloud.NewDomain, idempotencyKey string) cloud.Result {
	m.mu.Lock()
	defer m.mu.Unlock()

	id, repeated := m.keys[idempotencyKey]
	if !repeated {
		id = "fake-" + strconv.Itoa(len(m.keys)+1)
		m.keys[idempotencyKey] = id
		m.domains[id] = fakeDomain(id, domain, "pending", "pending", "pending")
	}

	return cloud.Result{Action: cloud.OK, Domains: []cloud.Domain{m.domains[id]}}
}

func (m *memory) List(context.Context, string) cloud.Result {
	m.mu.Lock()
	defer m.mu.Unlock()

	result := cloud.Result{Action: cloud.OK}
	for _, domain := range m.domains {
		// Laravel Cloud leaves these out of a list.
		domain.Stage, domain.Records, domain.WWW, domain.Wildcard = "", nil, cloud.Host{}, cloud.Host{}
		result.Domains = append(result.Domains, domain)
	}

	return result
}

func (m *memory) Get(_ context.Context, id string) cloud.Result {
	m.mu.Lock()
	defer m.mu.Unlock()

	domain, ok := m.domains[id]
	if !ok {
		return cloud.Result{Action: cloud.ConfirmMissing, Status: 404}
	}

	return cloud.Result{Action: cloud.OK, Domains: []cloud.Domain{domain}}
}

func (m *memory) Verify(ctx context.Context, id string) cloud.Result { return m.Get(ctx, id) }

func (m *memory) Delete(_ context.Context, id string) cloud.Result {
	m.mu.Lock()
	defer m.mu.Unlock()

	delete(m.domains, id)

	return cloud.Result{Action: cloud.OK}
}

func (m *memory) put(id string, domain cloud.NewDomain, hostname, ssl, origin string) {
	m.mu.Lock()
	defer m.mu.Unlock()

	m.domains[id] = fakeDomain(id, domain, hostname, ssl, origin)
}

func fakeDomain(id string, domain cloud.NewDomain, hostname, ssl, origin string) cloud.Domain {
	host := func(name string) cloud.Host {
		host := cloud.Host{HostnameStatus: &hostname, SSLStatus: &ssl, OriginStatus: &origin}
		proxied := domain.Cloudflare == string(clouddomains.CloudflareProxy)
		if domain.ZeroDowntime && !proxied {
			host.Records = append(host.Records, cloud.Record{
				Type: "TXT", Name: "_cf-custom-hostname." + strings.TrimPrefix(name, "*."), Value: "example-token", Purpose: "ownership",
			})
		}
		if domain.ZeroDowntime || domain.Wildcard || proxied {
			challenge := "_acme-challenge." + strings.TrimPrefix(name, "*.")
			host.Records = append(host.Records, cloud.Record{
				Type: "CNAME", Name: challenge, Value: challenge + ".example.net", Purpose: "certificate",
			})
		}
		target := cloud.Record{Type: "A", Name: name, Value: "203.0.113.10", Purpose: "origin"}
		if domain.Cloudflare != string(clouddomains.CloudflareNone) {
			target.Type, target.Value = "CNAME", "target.example.net"
		}
		host.Records = append(host.Records, target)

		return host
	}

	created := cloud.Domain{ID: id, Name: domain.Hostname, Stage: "origin", Host: host(domain.Hostname)}
	if domain.ZeroDowntime && ssl == "pending" {
		created.Stage = "pre_verification"
	}
	if domain.WWWRedirect != nil {
		created.WWW = host("www." + domain.Hostname)
	}
	if domain.Wildcard {
		created.Wildcard = host("*." + domain.Hostname)
	}

	return created
}
