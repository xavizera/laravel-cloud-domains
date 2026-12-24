package clouddomains_test

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"go.laravel.com/db"
	"go.laravel.com/eventtest"
	"go.laravel.com/httpclienttest"
	"go.laravel.com/laraveltest"
	"go.laravel.com/model"

	clouddomains "github.com/xavizera/laravel-cloud-domains/go"
)

func TestARemovalDuringTheCreateRequestWins(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	requests := 0
	fake := httpclienttest.New(client).Respond("*", httpclienttest.AnswerFunc(func(req *httpclienttest.Request) httpclienttest.Answer {
		requests++
		if requests == 1 {
			must(t, clouddomains.Remove(ctx, &clouddomains.Domain{ID: domain.ID}))
		}
		if req.Method == "DELETE" {
			return httpclienttest.Status(204)
		}

		return cloudAnswer(t, "domain-pending")
	}))

	must(t, clouddomains.Process(ctx, domain))

	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateRemoving)
	equal(t, "cloud ID", domain.CloudID, nil)

	work(t, client)

	sent := []string{}
	for _, req := range fake.Sent() {
		sent = append(sent, req.Method+" "+req.Header.Get("Idempotency-Key"))
	}
	create := "POST " + domain.ID.String() + "-1"
	equal(t, "requests", strings.Join(sent, ", "), strings.Join([]string{create, create, "DELETE "}, ", "))
	client.AssertModelMissing(domain)
}

func TestARemovalDuringAPollWins(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	must(t, model.Update(ctx, domain, db.Values{"state": clouddomains.StatePendingDNS, "cloud_id": cloudID(t, "domain-verified")}))

	events := eventtest.New(client, eventtest.Only(clouddomains.DomainActivated{}))
	httpclienttest.New(client).Respond("*", httpclienttest.AnswerFunc(func(*httpclienttest.Request) httpclienttest.Answer {
		must(t, clouddomains.Remove(ctx, &clouddomains.Domain{ID: domain.ID}))

		return cloudAnswer(t, "list-verified")
	}))

	must(t, clouddomains.Poll(ctx))

	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateRemoving)
	events.AssertNothingDispatched()
}

func TestAnOldPollDoesNotReportTheSameLossOfReadinessTwice(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	must(t, model.Update(ctx, domain, db.Values{"state": clouddomains.StateActive, "cloud_id": cloudID(t, "domain-verified")}))
	events := eventtest.New(client, eventtest.Only(clouddomains.DomainNeedsAttention{}))
	httpclienttest.New(client).Respond("*", httpclienttest.AnswerFunc(func(*httpclienttest.Request) httpclienttest.Answer {
		must(t, model.Update(ctx, domain, db.Values{"reason": clouddomains.ReasonNotReady}))

		return cloudAnswer(t, "list-origin-lost")
	}))

	must(t, clouddomains.Poll(ctx))
	events.AssertNothingDispatched()
}

func TestAReadinessChangeDoesNotHideAConfirmedDeletion(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	must(t, model.Update(ctx, domain, db.Values{"state": clouddomains.StateActive, "cloud_id": "domain-1"}))
	events := eventtest.New(client, eventtest.Only(clouddomains.DomainDeactivated{}, clouddomains.DomainNeedsAttention{}))
	fake := httpclienttest.New(client)
	fake.Respond("*/domains/domain-1", httpclienttest.AnswerFunc(func(*httpclienttest.Request) httpclienttest.Answer {
		must(t, model.Update(ctx, domain, db.Values{"reason": clouddomains.ReasonNotReady}))
		return httpclienttest.Status(404)
	}))
	fake.Respond("*", httpclienttest.JSON(map[string]any{"data": []any{}}))

	must(t, clouddomains.Poll(ctx))

	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateNeedsAttention)
	equal(t, "reason", deref(domain.Reason), clouddomains.ReasonSetupFailed)
	events.AssertDispatchedTimes[clouddomains.DomainDeactivated](1)
	events.AssertDispatchedTimes[clouddomains.DomainNeedsAttention](1)
}

func TestAnOldPollCannotTouchARestartedSetup(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	must(t, model.Update(ctx, domain, db.Values{"state": clouddomains.StatePendingDNS, "cloud_id": cloudID(t, "domain-failed")}))

	httpclienttest.New(client).Respond("*", httpclienttest.AnswerFunc(func(*httpclienttest.Request) httpclienttest.Answer {
		_, err := model.Query[clouddomains.Domain]().WhereEq("id", domain.ID).Update(ctx, db.Values{"attempt": 2, "cloud_id": "new"})
		must(t, err)

		return cloudAnswer(t, "list-failed")
	}))

	must(t, clouddomains.Poll(ctx))

	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StatePendingDNS)
	equal(t, "reason", domain.Reason, nil)
	equal(t, "attempt", domain.Attempt, 2)
}

func TestAStaleJobCannotTouchANewClaim(t *testing.T) {
	client := newApp(t)
	ctx := client.Context()
	fake := httpclienttest.New(client)

	stale := add(t, client, newTeam(t, client), "portal.example.com")
	_, err := model.Destroy[clouddomains.Domain](ctx, stale.ID)
	must(t, err)
	added := add(t, client, newTeam(t, client), "portal.example.com")

	must(t, clouddomains.Process(ctx, stale))

	client.Refresh(added)
	equal(t, "state", added.State, clouddomains.StateProvisioning)
	equal(t, "create sent", added.CreateSentAt, nil)
	fake.AssertNothingSent()
}

const workers = 8

func TestParallelOwnersGetAHostnameOnlyOnce(t *testing.T) {
	client := newSharedApp(t)
	teams := make([]*Team, workers)
	for i := range teams {
		teams[i] = newTeam(t, client)
	}

	var mu sync.Mutex
	refused := 0
	parallel(func(worker int) {
		_, err := clouddomains.Add(client.Context(), teams[worker], "portal.example.com")
		if errors.Is(err, clouddomains.ErrHostnameUnavailable) {
			mu.Lock()
			refused++
			mu.Unlock()
		} else if err != nil {
			t.Error(err)
		}
	})

	equal(t, "refused", refused, workers-1)
	// One job creates the domain, and the other one is its wake.
	client.AssertDatabaseCount("cloud_domains", 1).AssertDatabaseCount("jobs", 2)
}

func TestParallelRequestsMakeOneDomainPerOwner(t *testing.T) {
	client := newSharedApp(t)
	team := newTeam(t, client)

	parallel(func(int) {
		if _, err := clouddomains.Add(client.Context(), team, "portal.example.com"); err != nil {
			t.Error(err)
		}
	})

	client.AssertDatabaseCount("cloud_domains", 1).AssertDatabaseCount("jobs", 2)
}

func TestParallelWorkersMakeOneAttempt(t *testing.T) {
	client := newSharedApp(t)
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	fake := httpclienttest.New(client).Respond("*", cloudAnswer(t, "domain-pending"))

	parallel(func(int) {
		own := *domain
		if err := clouddomains.Process(client.Context(), &own); err != nil {
			t.Error(err)
		}
	})

	// Repeating the request is safe, because every worker sends the same key.
	for _, req := range fake.Sent() {
		equal(t, "key", req.Header.Get("Idempotency-Key"), domain.ID.String()+"-1")
	}
	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StatePendingDNS)
}

// On MySQL, a transaction keeps reading rows as they were when it started. The
// removal has to see the change anyway.
func TestARemovalInsideATransactionSeesOtherChanges(t *testing.T) {
	client := newSharedApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")

	must(t, db.Transaction(ctx, func(tx context.Context) error {
		if strings.HasPrefix(databaseURL(), "mariadb") {
			// MariaDB can refuse to lock a changed row. MySQL never does.
			if _, err := db.Exec(tx, "set session innodb_snapshot_isolation = off"); err != nil {
				return err
			}
		}
		if _, err := model.Find[clouddomains.Domain](tx, domain.ID); err != nil {
			return err
		}
		if _, err := model.Query[clouddomains.Domain]().WhereEq("id", domain.ID).Update(ctx, db.Values{"state": clouddomains.StateActive}); err != nil {
			return err
		}

		return clouddomains.Remove(tx, domain)
	}))

	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateRemoving)
}

func TestParallelOwnersCannotAddDomainsThatOverlap(t *testing.T) {
	client := newSharedApp(t)
	wildcard := clouddomains.Options{Wildcard: true}
	redirect := clouddomains.Options{WWWRedirect: clouddomains.RootToWWW}

	for name, test := range map[string]struct {
		hostnames [2]string
		options   clouddomains.Options
	}{
		"a wildcard and a hostname below it": {[2]string{"%d.example.com", "a.b.%d.example.com"}, wildcard},
		"a redirect and its www name":        {[2]string{"%d.example.org", "www.%d.example.org"}, redirect},
	} {
		t.Run(name, func(t *testing.T) {
			teams := [workers]*Team{}
			for i := range teams {
				teams[i] = newTeam(t, client)
			}

			for round := range 10 {
				var added [2]atomic.Int32
				parallel(func(worker int) {
					// Half of the owners want the one, and half of them the other.
					kind, options := worker%2, clouddomains.Options{}
					if kind == 0 {
						options = test.options
					}
					_, err := clouddomains.AddWith(client.Context(), teams[worker], fmt.Sprintf(test.hostnames[kind], round), options)
					if err == nil {
						added[kind].Add(1)
					} else if !errors.Is(err, clouddomains.ErrHostnameUnavailable) {
						t.Error(err)
					}
				})
				equal(t, "added", added[0].Load()+added[1].Load(), 1)
			}
		})
	}
}

// On MySQL and MariaDB, the read for overlaps also locks the gaps between rows,
// so these would deadlock if adds didn't take turns.
func TestParallelOwnersCanAddUnrelatedDomains(t *testing.T) {
	client := newSharedApp(t)
	const owners = 24
	teams := [owners]*Team{}
	for i := range teams {
		teams[i] = newTeam(t, client)
	}

	const rounds = 5
	for round := range rounds {
		parallelWith(owners, func(worker int) {
			options := clouddomains.Options{Wildcard: worker%3 == 0}
			hostname := fmt.Sprintf("zone-%d-%d.example", worker, round)
			if worker%3 == 1 {
				hostname = "shop." + hostname
			}
			if _, err := clouddomains.AddWith(client.Context(), teams[worker], hostname, options); err != nil {
				t.Errorf("%s: %v", hostname, err)
			}
		})
	}

	client.AssertDatabaseCount("cloud_domains", rounds*owners)
}

// The search below a wildcard reads every hostname. It must not lock the rows
// that jobs change.
func TestAddingAWildcardDoesNotBlockUnrelatedDomains(t *testing.T) {
	client := newSharedApp(t)
	ctx := client.Context()
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	team := newTeam(t, client)

	must(t, db.Transaction(ctx, func(tx context.Context) error {
		if _, err := clouddomains.AddWith(tx, team, "example.org", clouddomains.Options{Wildcard: true}); err != nil {
			return err
		}

		// This uses another connection, and would wait for the transaction.
		short, cancel := context.WithTimeout(ctx, 5*time.Second)
		defer cancel()
		_, err := model.Query[clouddomains.Domain]().WhereEq("id", domain.ID).Update(short, db.Values{"state": clouddomains.StateRemoving})

		return err
	}))

	client.Refresh(domain)
	equal(t, "state", domain.State, clouddomains.StateRemoving)
}

// On MySQL, a transaction keeps reading rows as they were when it started. The
// check for overlaps has to see a newer domain anyway.
func TestAddingInsideATransactionSeesOtherDomains(t *testing.T) {
	client := newSharedApp(t)
	ctx := client.Context()
	first, second := newTeam(t, client), newTeam(t, client)

	must(t, db.Transaction(ctx, func(tx context.Context) error {
		if strings.HasPrefix(databaseURL(), "mariadb") {
			// MariaDB can refuse to lock a changed row. MySQL never does.
			if _, err := db.Exec(tx, "set session innodb_snapshot_isolation = off"); err != nil {
				return err
			}
		}
		if _, err := model.Query[clouddomains.Domain]().Count(tx); err != nil {
			return err
		}
		addWith(t, client, first, "example.com", clouddomains.Options{Wildcard: true})

		_, err := clouddomains.Add(tx, second, "shop.example.com")
		expectCode(t, "shop.example.com", err, "hostname_unavailable")

		return nil
	}))

	client.AssertDatabaseCount("cloud_domains", 1)
}

// newSharedApp commits for real, so that several connections see each other's
// changes. It drops every table in the test database.
func newSharedApp(t *testing.T) *laraveltest.Client {
	t.Helper()
	if strings.HasPrefix(databaseURL(), "sqlite") {
		t.Skip("needs MySQL, MariaDB, or PostgreSQL")
	}

	client := laraveltest.New(t, options(), environment, laraveltest.Queue("database"))
	client.Command("migrate:fresh --force").AssertSuccessful()

	return client
}

func parallel(run func(worker int)) { parallelWith(workers, run) }

func parallelWith(workers int, run func(worker int)) {
	start := make(chan struct{})
	var group sync.WaitGroup
	for worker := range workers {
		group.Go(func() {
			<-start
			run(worker)
		})
	}
	close(start)
	group.Wait()
}
