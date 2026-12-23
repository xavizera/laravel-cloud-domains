package clouddomains_test

import (
	"context"
	"encoding/json"
	"errors"
	"maps"
	"regexp"
	"strconv"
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

	payload, err := db.Table("jobs").OrderBy("id").Value[string](client.Context(), "payload")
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

func TestOnlyCloudHostsResolveToNothingWithoutAQuery(t *testing.T) {
	queries := 0
	configured := options(func(config *clouddomains.Config) { config.Reserved = []string{"reserved.example.com"} })
	configured.QueryListener = func(context.Context, db.ExecutedQuery) { queries++ }
	client := laraveltest.New(t, configured, environment, laraveltest.RefreshDatabase, laraveltest.Queue("database"))
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	clouddomainstest.New(t, client).Activate(domain)
	// This one connected before the application reserved it.
	must(t, model.Update(client.Context(), domain, db.Values{"hostname": "reserved.example.com"}))

	queries = 0
	for _, hostname := range []string{"my-app.laravel.cloud", "MY-APP.laravel.cloud.", "localhost"} {
		equal(t, hostname, resolve(t, client, hostname), nil)
	}
	equal(t, "queries", queries, 0)

	equal(t, "reserved", resolve(t, client, "reserved.example.com").ID, domain.ID)

	// This one connected before it became the host of APP_URL.
	must(t, model.Update(client.Context(), domain, db.Values{"hostname": "app.example.net"}))
	equal(t, "app", resolve(t, client, "app.example.net").ID, domain.ID)
}

func TestTheMiddlewareFindsTheDomain(t *testing.T) {
	routes := laraveltest.OptionFunc(func(_ testing.TB, options *laravel.Options) {
		options.Routes.Web = func(route *routing.Router, _ *config.Config) {
			show := func(r *web.Request) *web.Response {
				domain := clouddomains.CustomDomain(r)
				if domain == nil {
					return web.Text("none")
				}

				return web.Text(domain.Hostname + " of team " + domain.OwnerID)
			}
			route.Get("/", show).Middleware(clouddomains.ResolveCustomDomain{})
			route.Get("/without", show)
		}
	})
	client := newApp(t, routes)
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	clouddomainstest.New(t, client).Activate(domain)

	client.Get("https://portal.example.com/").AssertOK().AssertSee("portal.example.com of team " + domain.OwnerID)
	client.Get("https://other.example.com/").AssertOK().AssertSee("none")
	client.Get("https://app.example.net/").AssertOK().AssertSee("none")
	client.Get("https://portal.example.com/without").AssertOK().AssertSee("none")

	// Without its table, the query fails.
	broken := laraveltest.New(t, options(), environment, laraveltest.Env(map[string]string{"DATABASE_URL": "sqlite::memory:"}), routes)
	broken.Get("https://portal.example.com/").AssertStatus(500)
	broken.Get("https://my-app.laravel.cloud/").AssertOK()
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

func TestTheSyncRunsHourlyAndNeedsConfiguration(t *testing.T) {
	newApp(t).Command("schedule:list").AssertSuccessful().
		AssertOutputContains("cloud-domains:sync").
		AssertOutputContains("0 * * * *")

	const token, environmentID = "LARAVEL_CLOUD_API_TOKEN", "LARAVEL_CLOUD_ENVIRONMENT_ID"
	for setting, test := range map[string]struct {
		configure func(*clouddomains.Config)
		message   string
	}{
		"missing token":       {func(c *clouddomains.Config) { c.Token = "" }, "set " + token},
		"blank token":         {func(c *clouddomains.Config) { c.Token = " \t " }, "set " + token},
		"missing environment": {func(c *clouddomains.Config) { c.Environment = "" }, "set " + environmentID},
		"blank environment":   {func(c *clouddomains.Config) { c.Environment = " \t " }, "set " + environmentID},
		"both missing":        {func(c *clouddomains.Config) { c.Token, c.Environment = "", "" }, "set " + token + " and " + environmentID},
	} {
		t.Run(setting, func(t *testing.T) {
			client := laraveltest.New(t, options(test.configure), environment, laraveltest.RefreshDatabase, laraveltest.Queue("database"))
			fake := httpclienttest.New(client)
			team := newTeam(t, client)

			client.Command("cloud-domains:sync").AssertFailed().AssertErrorOutputContains(test.message)
			client.Command("cloud-domains:status").AssertFailed().
				AssertOutputContains("Missing").
				AssertOutputContains("Not checked").
				AssertErrorOutputContains(test.message)

			_, err := clouddomains.Add(client.Context(), team, "portal.example.com")
			for _, err := range []error{err, clouddomains.Poll(client.Context()), client.Attempt(clouddomains.WakeDomains{}).Err} {
				if !errors.Is(err, clouddomains.ErrNotConfigured) || err.Error() != test.message {
					t.Fatalf("got %v, want %s", err, test.message)
				}
			}
			client.AssertDatabaseEmpty("cloud_domains").AssertDatabaseEmpty("jobs")
			fake.AssertNothingSent()
		})
	}
}

func TestTheEnvironmentIDHasAFallback(t *testing.T) {
	for _, test := range []struct{ id, uuid, code, want string }{
		{"env-1", "env-2", "", "env-1"},
		{"", "env-2", "", "env-2"},
		{" \t ", "env-2", "", "env-2"},
		{"", " ", "", ""},
		{"env-1", "env-2", "env-3", "env-3"},
		{"", "env-2", "env-3", "env-3"},
	} {
		client := laraveltest.New(t, options(func(config *clouddomains.Config) {
			if test.code != "" {
				config.Environment = test.code
			}
		}), environment, laraveltest.Env(map[string]string{
			"LARAVEL_CLOUD_ENVIRONMENT_ID": test.id, "LARAVEL_CLOUD_ENV_UUID": test.uuid,
		}))
		if got := clouddomains.Environment(client.Context()); got != test.want {
			t.Errorf("%+v: got %q", test, got)
		}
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

	// The command's own request is enough to find the problem.
	must(t, model.Update(ctx, domain, db.Values{"operator_error": nil}))
	client.Command("cloud-domains:status").AssertExitCode(1).AssertOutputContains("100 pages")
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
	httpclienttest.New(client).Respond("*", httpclienttest.JSON(map[string]any{"data": []any{}}))
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	client.Command("cloud-domains:status").AssertSuccessful().AssertOutputContains("env-1")

	must(t, model.Update(client.Context(), domain, db.Values{"operator_error": clouddomains.OperatorErrorUnauthorized}))

	client.Command("cloud-domains:status").AssertFailed().
		AssertOutputContains("portal.example.com").
		AssertOutputContains("Laravel Cloud refused the request").
		AssertOutputMissing(secret).
		AssertErrorOutputContains("1 domain can't continue")

	must(t, model.Update(client.Context(), domain, db.Values{"operator_error": clouddomains.OperatorErrorEnvironmentMismatch}))

	client.Command("cloud-domains:status").AssertFailed().
		AssertOutputContains("This domain belongs to another environment than the one your application uses.")
}

func TestTheStatusCommandTestsTheConnection(t *testing.T) {
	list := httpclienttest.JSON(map[string]any{"data": []any{}})
	refused := "Laravel Cloud refused the request. Check the token's expiry and permissions, and your organization's billing."
	noAnswer := "No answer. Try again later."

	for i, test := range []struct {
		answer httpclienttest.Answer
		text   string
		exit   int
	}{
		{list, "Connected", 0},
		{list.WithStatus(401), refused, 1},
		{list.WithStatus(403), refused, 1},
		{list.WithStatus(404), "The token can't reach the environment.", 1},
		{list.WithStatus(422), "Laravel Cloud rejected the request. Update this package, or report the problem.", 1},
		{list.WithStatus(429), noAnswer, 0},
		{list.WithStatus(500), noAnswer, 0},
		{httpclienttest.FailedConnection(), noAnswer, 0},
	} {
		t.Run(strconv.Itoa(i)+" "+test.text, func(t *testing.T) {
			client := newApp(t).FreezeSecond()
			domain := add(t, client, newTeam(t, client), "portal.example.com")
			events := eventtest.New(client)
			fake := httpclienttest.New(client).Respond("https://cloud.laravel.com/api/environments/env-1/domains*", test.answer)

			result := client.Command("cloud-domains:status").AssertExitCode(test.exit).AssertOutputContains(test.text)
			row := regexp.MustCompile(`(?m)Laravel Cloud\s+\S*\s*` + regexp.QuoteMeta(test.text))
			if !row.MatchString(result.Stdout) {
				t.Errorf("no row shows %q:\n%s", test.text, result.Stdout)
			}

			fake.AssertSentCount(1)
			events.AssertNotDispatched[clouddomains.DomainNeedsOperator]()
			after := client.Find[clouddomains.Domain](domain.ID)
			equal(t, "operator error", after.OperatorError, nil)
			equal(t, "changed", after.UpdatedAt.Equal(domain.UpdatedAt), true)
			client.AssertDatabaseCount("jobs", 2)
		})
	}
}

func TestPruningRemovesOnlyOldSetupsThatNeverConnected(t *testing.T) {
	client := newApp(t).FreezeSecond()
	ctx, now := client.Context(), client.Now()
	week := now.UTC().AddDate(0, 0, -7)

	setup := func(name string, changes db.Values) *clouddomains.Domain {
		domain := add(t, client, newTeam(t, client), name+".example.com")
		values := db.Values{"state": clouddomains.StateNeedsAttention, "next_check_at": nil, "updated_at": week}
		maps.Copy(values, changes)
		_, err := model.Query[clouddomains.Domain]().WhereEq("id", domain.ID).Update(ctx, values)
		must(t, err)

		return domain
	}
	old := setup("old", nil)
	recent := setup("recent", db.Values{"updated_at": week.Add(time.Second)})
	connected := setup("connected", db.Values{"activated_at": now.AddDate(-1, 0, 0)})
	pending := setup("pending", db.Values{"state": clouddomains.StatePendingDNS})

	states := func(want ...clouddomains.State) {
		t.Helper()
		for i, domain := range []*clouddomains.Domain{old, recent, connected, pending} {
			client.Refresh(domain)
			equal(t, domain.Hostname, domain.State, want[i])
		}
	}

	client.Command("cloud-domains:prune").AssertSuccessful().AssertErrorOutputContains("Removed 1 domain.")
	states(clouddomains.StateRemoving, clouddomains.StateNeedsAttention, clouddomains.StateNeedsAttention, clouddomains.StatePendingDNS)

	client.Command("cloud-domains:prune --days=3650").AssertSuccessful().AssertErrorOutputContains("Removed 0 domains.")
	client.Command("cloud-domains:prune --days=6").AssertSuccessful().AssertErrorOutputContains("Removed 1 domain.")
	client.Command("cloud-domains:prune --days=1").AssertSuccessful().AssertErrorOutputContains("Removed 0 domains.")
	states(clouddomains.StateRemoving, clouddomains.StateRemoving, clouddomains.StateNeedsAttention, clouddomains.StatePendingDNS)

	// Nothing was created on Laravel Cloud, so the normal removal only has to free the hostname.
	must(t, model.Delete(ctx, pending))
	work(t, client)
	client.AssertModelMissing(old)
}

func TestPruningKeepsASetupThatWasRetriedAfterItWasSelected(t *testing.T) {
	var retry func()
	client := newApp(t, laraveltest.OptionFunc(func(_ testing.TB, options *laravel.Options) {
		options.QueryListener = func(_ context.Context, q db.ExecutedQuery) {
			if retry != nil && strings.Contains(q.SQL, "activated_at") {
				run := retry
				retry = nil
				run()
			}
		}
	}))
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	clouddomainstest.New(t, client).Fail(domain)
	client.Travel(8 * 24 * time.Hour)
	retry = func() { must(t, clouddomains.Verify(client.Context(), domain)) }

	client.Command("cloud-domains:prune").AssertSuccessful().AssertErrorOutputContains("Removed 0 domains.")

	equal(t, "retried", retry == nil, true)
	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateProvisioning)
}

func TestPruningNeedsAWholeNumberOfDays(t *testing.T) {
	client := newApp(t)
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	clouddomainstest.New(t, client).Fail(domain)
	client.Travel(365 * 24 * time.Hour)

	for _, days := range []string{"0", "-1", "3651", "9223372036854775807"} {
		client.Command("cloud-domains:prune --days=" + days).AssertFailed().
			AssertErrorOutputContains("--days must be a whole number from 1 to 3650.")
	}
	for _, days := range []string{"1.5", "week", ""} {
		client.Command("cloud-domains:prune --days=" + days).AssertExitCode(2)
	}

	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateNeedsAttention)
}

func TestTheOperatorHearsLastAndOnlyAboutANewProblem(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	stale := *domain
	events := eventtest.New(client, eventtest.Only(
		clouddomains.DomainDeactivated{}, clouddomains.DomainNeedsAttention{}, clouddomains.DomainNeedsOperator{},
	))
	unauthorized := db.Values{"operator_error": clouddomains.OperatorErrorUnauthorized}

	must(t, clouddomains.Update(ctx, domain, unauthorized))
	equal(t, "problem", *events.Dispatched[clouddomains.DomainNeedsOperator]()[0].Domain.OperatorError, clouddomains.OperatorErrorUnauthorized)

	// Another worker read the domain before the problem was recorded.
	must(t, clouddomains.Update(ctx, &stale, unauthorized))
	events.AssertDispatchedTimes[clouddomains.DomainNeedsOperator](1)

	// A known loss of readiness doesn't hide a new problem.
	must(t, model.Update(ctx, domain, db.Values{"reason": clouddomains.ReasonNotReady}))
	must(t, clouddomains.Update(ctx, domain, db.Values{"operator_error": clouddomains.OperatorErrorRequestRejected}))
	events.AssertDispatchedTimes[clouddomains.DomainNeedsAttention](2)
	events.AssertDispatchedTimes[clouddomains.DomainNeedsOperator](2)

	// Clearing it is no news, but its return is.
	must(t, clouddomains.Update(ctx, domain, db.Values{"operator_error": nil}))
	events.AssertDispatchedTimes[clouddomains.DomainNeedsOperator](2)
	must(t, clouddomains.Update(ctx, domain, db.Values{"operator_error": clouddomains.OperatorErrorRequestRejected}))
	events.AssertDispatchedTimes[clouddomains.DomainNeedsOperator](3)
}

func TestTheOperatorEventComesLast(t *testing.T) {
	s := &scenario{T: t}
	client := newApp(t, laraveltest.OptionFunc(func(_ testing.TB, options *laravel.Options) {
		options.Listeners = []laravel.Listener{
			listen[clouddomains.DomainNeedsOperator](s, "operator"),
			listen[clouddomains.DomainNeedsAttention](s, "attention"),
			listen[clouddomains.DomainDeactivated](s, "deactivated"),
		}
	}))
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	must(t, clouddomains.Update(client.Context(), domain, db.Values{"operator_error": clouddomains.OperatorErrorUnauthorized}))

	equal(t, "events", strings.Join(s.events, " "), "deactivated attention operator")
}

func TestJobsUseTheConfiguredQueue(t *testing.T) {
	client := newApp(t, laraveltest.Env(map[string]string{"CLOUD_DOMAINS_QUEUE": "domains"}))
	add(t, client, newTeam(t, client), "portal.example.com")

	client.AssertDatabaseCount("jobs", 2).AssertDatabaseMissing("jobs", db.Values{"queue": "default"})
}
