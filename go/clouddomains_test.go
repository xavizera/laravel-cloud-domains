package clouddomains_test

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/config"
	"go.laravel.com/date"
	"go.laravel.com/db"
	"go.laravel.com/eventtest"
	"go.laravel.com/httpclienttest"
	"go.laravel.com/laraveltest"
	"go.laravel.com/model"
	"go.laravel.com/routing"
	"go.laravel.com/web"

	clouddomains "github.com/xavizera/laravel-cloud-domains/go"
	"github.com/xavizera/laravel-cloud-domains/go/clouddomainstest"
)

func TestADomainGoesFromAddedToRemoved(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	cloud := clouddomainstest.New(t, client)
	events := eventtest.New(client, eventtest.Only(
		clouddomains.DomainActivated{}, clouddomains.DomainDeactivated{}, clouddomains.DomainRemoved{},
	))

	team := newTeam(t, client)
	domain := add(t, client, team, "Portal.Example.com")
	equal(t, "hostname", domain.Hostname, "portal.example.com")
	equal(t, "state", domain.State, clouddomains.StateProvisioning)
	equal(t, "records", len(domain.DNSRecords), 0)

	cloud.Provision(domain)
	equal(t, "state", domain.State, clouddomains.StatePendingDNS)
	equal(t, "record type", domain.DNSRecords[0].Type, "A")
	if resolve(t, client, "portal.example.com") != nil {
		t.Fatal("a pending domain resolved")
	}

	cloud.Activate(domain)
	equal(t, "active", domain.IsActive(), true)
	resolved := resolve(t, client, "PORTAL.example.com.")
	equal(t, "owner", resolved.Owner.(*Team).ID, team.ID)
	events.AssertDispatched(func(e clouddomains.DomainActivated) bool { return e.Domain.ID == domain.ID && e.Domain.IsActive() })

	must(t, clouddomains.Remove(ctx, resolved))
	equal(t, "state", resolved.State, clouddomains.StateRemoving)
	equal(t, "owner after a change", resolved.Owner.(*Team).ID, team.ID)
	if resolve(t, client, "portal.example.com") != nil {
		t.Fatal("a removed domain resolved")
	}
	events.AssertDispatched(func(e clouddomains.DomainDeactivated) bool { return e.Domain.ID == domain.ID })

	cloud.FinishRemoval(domain)
	client.AssertModelMissing(domain)
	events.AssertDispatched(func(e clouddomains.DomainRemoved) bool {
		return e.ID == domain.ID && e.OwnerType == "team" && e.OwnerID == domain.OwnerID
	})

	// Removing twice is harmless.
	must(t, clouddomains.Remove(ctx, domain))
}

func TestEveryKindOfOwnerHasItsOwnDomains(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	cloud := clouddomainstest.New(t, client)
	team, site := newTeam(t, client), &Site{}
	must(t, model.Create(ctx, site))

	first := add(t, client, team, "portal.example.com")
	add(t, client, newTeam(t, client), "other.example.com")
	second, err := clouddomains.Add(ctx, site, "site.example.com")
	must(t, err)

	domains, err := clouddomains.For(team).Get(ctx)
	must(t, err)
	equal(t, "domains", len(domains), 1)
	equal(t, "domain", domains[0].ID, first.ID)

	found, err := clouddomains.For(site).Sole(ctx)
	must(t, err)
	equal(t, "domain", found.ID, second.ID)
	equal(t, "owner type", found.OwnerType, "website")

	cloud.Activate(second)
	equal(t, "owner", resolve(t, client, "site.example.com").Owner.(*Site).ID, site.ID)

	count, err := clouddomains.For(&Team{}).Count(ctx)
	must(t, err)
	equal(t, "domains of an unsaved owner", count, 0)
}

func TestAnUnsavedOwnerIsRefused(t *testing.T) {
	client := newApp(t)

	if _, err := clouddomains.Add(client.Context(), &Team{}, "portal.example.com"); err == nil {
		t.Fatal("the domain was added")
	}
	client.AssertDatabaseEmpty("cloud_domains")
}

func TestAFailedSetupStartsAgainWhenAsked(t *testing.T) {
	client := newApp(t)
	cloud := clouddomainstest.New(t, client)
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	cloud.Fail(domain)
	equal(t, "state", domain.State, clouddomains.StateNeedsAttention)
	equal(t, "reason", deref(domain.Reason), clouddomains.ReasonSetupFailed)

	must(t, clouddomains.Verify(client.Context(), domain))
	work(t, client)

	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StatePendingDNS)
	equal(t, "attempt", domain.Attempt, 2)
	equal(t, "reason", domain.Reason, nil)

	cloud.Activate(domain)
	equal(t, "active", domain.IsActive(), true)
}

func TestReservedAndInvalidHostnamesAreRefused(t *testing.T) {
	client := laraveltest.New(t, options(func(config *clouddomains.Config) {
		config.Reserved = []string{"*.saas.example"}
	}), environment, laraveltest.RefreshDatabase, laraveltest.Queue("database"))
	team := newTeam(t, client)

	for hostname, want := range map[string]error{
		"app.example.net": clouddomains.ErrReservedHostname,
		"x.saas.example":  clouddomains.ErrReservedHostname,
		"x.laravel.cloud": clouddomains.ErrReservedHostname,
		"localhost":       clouddomains.ErrInvalidHostname,
	} {
		if _, err := clouddomains.Add(client.Context(), team, hostname); !errors.Is(err, want) {
			t.Errorf("%s: got %v, want %v", hostname, err, want)
		}
	}
}

func TestTheFirstOwnerToAddAHostnameHoldsItUntilRemoval(t *testing.T) {
	client := newApp(t)
	cloud := clouddomainstest.New(t, client)
	first, second := newTeam(t, client), newTeam(t, client)
	domain := add(t, client, first, "portal.example.com")

	unavailable := func(team *Team) {
		t.Helper()
		if _, err := clouddomains.Add(client.Context(), team, "portal.example.com"); !errors.Is(err, clouddomains.ErrHostnameUnavailable) {
			t.Fatalf("got %v", err)
		}
	}

	equal(t, "same claim", add(t, client, first, "PORTAL.example.com").ID, domain.ID)
	unavailable(second)

	cloud.Provision(domain)
	must(t, clouddomains.Remove(client.Context(), domain))
	unavailable(first)
	unavailable(second)

	cloud.FinishRemoval(domain)
	equal(t, "owner", add(t, client, second, "portal.example.com").OwnerID != domain.OwnerID, true)
}

func TestAddingADomainCreatesItWithoutWaitingForTheSync(t *testing.T) {
	client := newApp(t)
	clouddomainstest.New(t, client)
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	work(t, client)

	client.Refresh(domain)
	equal(t, "records", len(domain.DNSRecords), 1)
}

func TestARolledBackAddLeavesNothingBehind(t *testing.T) {
	client := newApp(t)
	team := newTeam(t, client)
	failure := errors.New("no")

	err := db.Transaction(client.Context(), func(ctx context.Context) error {
		_, err := clouddomains.Add(ctx, team, "portal.example.com")
		must(t, err)

		return failure
	})
	if !errors.Is(err, failure) {
		t.Fatal(err)
	}
	client.AssertDatabaseEmpty("cloud_domains").AssertDatabaseEmpty("jobs")
}

func TestANewDomainIsDueAgainAtTheNextSync(t *testing.T) {
	client := newApp(t)
	cloud := clouddomainstest.New(t, client)
	client.TravelTo(time.Date(2026, 1, 1, 0, 0, 20, 0, time.UTC))
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	cloud.Provision(domain)
	must(t, clouddomains.Poll(client.Context()))

	client.Refresh(domain)
	equal(t, "next check", domain.NextCheckAt.UTC(), time.Date(2026, 1, 1, 0, 1, 0, 0, time.UTC))
}

func TestRetryAfterIsRespected(t *testing.T) {
	client := newApp(t).FreezeSecond()
	httpclienttest.New(client).Respond("*", httpclienttest.Status(429).WithHeader("Retry-After", "900"))
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	work(t, client)

	client.Refresh(domain)
	equal(t, "wait", domain.NextCheckAt.Sub(date.Now(client.Context())), 15*time.Minute)
}

func TestSecretsStayOutOfJobsAndJSON(t *testing.T) {
	client := newApp(t)
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	payload, err := db.Table("jobs").Value[string](client.Context(), "payload")
	must(t, err)
	if !strings.Contains(payload, domain.ID.String()) || strings.Contains(payload, secret) {
		t.Fatalf("got payload %s", payload)
	}

	domain.OperatorError = new(clouddomains.OperatorErrorUnauthorized)
	encoded, err := json.Marshal(domain)
	must(t, err)
	for _, hidden := range []string{"operator_error", "unauthorized", "environment", "env-1", "cloud_id", "attempt", "create_"} {
		if strings.Contains(string(encoded), hidden) {
			t.Errorf("the JSON shows %s: %s", hidden, encoded)
		}
	}
}

func TestAHandlerResolvesTheRequestHost(t *testing.T) {
	client := newApp(t, laraveltest.OptionFunc(func(_ testing.TB, options *laravel.Options) {
		options.Routes.Web = func(route *routing.Router, _ *config.Config) {
			route.Get("/", func(r *web.Request) *web.Response {
				domain, err := clouddomains.Resolve(r, r.Hostname())
				if err != nil {
					return web.Fail(err)
				}
				if domain == nil {
					return web.Text("unknown")
				}

				return web.Text(domain.Hostname)
			})
		}
	}))
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	clouddomainstest.New(t, client).Activate(domain)

	client.Get("https://portal.example.com/").AssertOK().AssertSee("portal.example.com")
	client.Get("https://other.example.com/").AssertOK().AssertSee("unknown")
}

func TestTheSyncRunsEveryMinuteAndNeedsConfiguration(t *testing.T) {
	newApp(t).Command("schedule:list").AssertSuccessful().
		AssertOutputContains("cloud-domains:sync").
		AssertOutputContains("* * * * *")

	for setting, configure := range map[string]func(*clouddomains.Config){
		"missing token":       func(c *clouddomains.Config) { c.Token = "" },
		"blank token":         func(c *clouddomains.Config) { c.Token = " \t " },
		"missing environment": func(c *clouddomains.Config) { c.Environment = "" },
		"blank environment":   func(c *clouddomains.Config) { c.Environment = " \t " },
	} {
		client := laraveltest.New(t, options(configure), environment, laraveltest.RefreshDatabase, laraveltest.Queue("database"))
		team := newTeam(t, client)

		client.Command("cloud-domains:sync").AssertFailed().AssertErrorOutputContains("LARAVEL_CLOUD_API_TOKEN")
		client.Command("cloud-domains:status").AssertFailed().AssertOutputContains("Missing")

		if _, err := clouddomains.Add(client.Context(), team, "portal.example.com"); !errors.Is(err, clouddomains.ErrNotConfigured) {
			t.Fatalf("%s: got %v", setting, err)
		}
		client.AssertDatabaseEmpty("cloud_domains").AssertDatabaseEmpty("jobs")
	}
}

func TestAListThatExceedsThePageLimitNeedsOperatorAttention(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	must(t, model.Update(ctx, domain, db.Values{"state": clouddomains.StateActive, "cloud_id": "domain-1"}))
	fake := httpclienttest.New(client).Respond("*", httpclienttest.JSON(map[string]any{"data": []any{}, "links": map[string]any{"next": "more"}}))

	must(t, clouddomains.Poll(ctx))

	fake.AssertSentCount(100)
	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateActive)
	equal(t, "operator error", deref(domain.OperatorError), clouddomains.OperatorErrorPaginationLimitExceeded)
	client.Command("cloud-domains:status").AssertFailed().AssertOutputContains("100 pages")
}

func TestAPartialListCannotConfirmRemoval(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	must(t, model.Update(ctx, domain, db.Values{"state": clouddomains.StateRemoving, "cloud_id": "domain-1"}))
	fake := httpclienttest.New(client)
	fake.Respond("*/domains/domain-1", httpclienttest.Status(404))
	fake.Respond("*", httpclienttest.JSON(map[string]any{"data": []any{}, "links": map[string]any{"next": "more"}}))

	must(t, clouddomains.Process(ctx, domain))

	fake.AssertSent(func(req *httpclienttest.Request) bool { return req.Method == "DELETE" })
	fake.AssertSentCount(101)
	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateRemoving)
	equal(t, "operator error", deref(domain.OperatorError), clouddomains.OperatorErrorPaginationLimitExceeded)
	if _, err := clouddomains.Add(ctx, newTeam(t, client), domain.Hostname); !errors.Is(err, clouddomains.ErrHostnameUnavailable) {
		t.Fatalf("got %v for a hostname still being removed", err)
	}
}

func TestTheStatusCommandShowsProblemsToTheOperator(t *testing.T) {
	client := newApp(t)
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	client.Command("cloud-domains:status").AssertSuccessful().AssertOutputContains("env-1")

	must(t, model.Update(client.Context(), domain, db.Values{"operator_error": clouddomains.OperatorErrorUnauthorized}))

	client.Command("cloud-domains:status").AssertFailed().
		AssertOutputContains("portal.example.com").
		AssertOutputContains("Laravel Cloud refused the request").
		AssertOutputMissing(secret).
		AssertErrorOutputContains("1 domain can't continue")
}

func TestJobsUseTheConfiguredQueue(t *testing.T) {
	client := newApp(t, laraveltest.Env(map[string]string{"CLOUD_DOMAINS_QUEUE": "domains"}))
	add(t, client, newTeam(t, client), "portal.example.com")

	client.AssertDatabaseHas("jobs", db.Values{"queue": "domains"})
}
