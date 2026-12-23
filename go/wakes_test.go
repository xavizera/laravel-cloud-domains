package clouddomains_test

import (
	"context"
	"errors"
	"testing"
	"time"

	"go.laravel.com/db"
	"go.laravel.com/httpclienttest"
	"go.laravel.com/laraveltest"
	"go.laravel.com/model"
	"go.laravel.com/queuetest"

	clouddomains "github.com/xavizera/laravel-cloud-domains/go"
	"github.com/xavizera/laravel-cloud-domains/go/clouddomainstest"
)

func TestAWakeRunsJustAfterAMinuteStartsAndNeverWaitsOver15Minutes(t *testing.T) {
	for _, test := range []struct {
		now, due string
		delay    time.Duration
	}{
		{"00:00:20", "00:00:20", 41 * time.Second},
		{"00:00:20", "00:01:00", 41 * time.Second},
		{"00:00:20", "00:01:01", 101 * time.Second},
		{"00:00:20", "00:01:00.000001", 101 * time.Second},
		{"00:01:00", "00:01:00", 61 * time.Second},
		{"00:05:20", "00:01:00", 41 * time.Second},
		{"00:00:01", "00:15:00", 900 * time.Second},
		{"00:00:01.5", "00:15:00", 899500 * time.Millisecond},
		{"00:00:00.999999", "00:15:00", 0},
		{"00:00:00", "00:15:00", 0},
		{"00:00:30", "00:15:30", 0},
		{"00:00:30", "01:00:30", 0},
	} {
		t.Run(test.now+" to "+test.due, func(t *testing.T) {
			client := newApp(t).TravelTo(at(t, test.now))
			queued := queuetest.New(client)

			must(t, clouddomains.WakeFor(client.Context(), at(t, test.due)))

			if test.delay == 0 {
				queued.AssertNothingPushed()
				return
			}
			queued.AssertPushedTimes[clouddomains.WakeDomains](1)
			if got := queued.Pushed[clouddomains.WakeDomains]()[0].Delay; got != test.delay {
				t.Errorf("a check due at %s, at %s: got a delay of %s, want %s", test.due, test.now, got, test.delay)
			}
		})
	}
}

func TestWakesForTheSameMinuteAreQueuedOnce(t *testing.T) {
	client := newApp(t).TravelTo(at(t, "00:00:01"))
	ctx := client.Context()
	must(t, clouddomains.WakeFor(ctx, at(t, "00:15:00")))

	// The lock lasts as long as the longest delay.
	client.TravelTo(at(t, "00:14:59"))
	must(t, clouddomains.WakeFor(ctx, at(t, "00:15:00")))
	equal(t, "wakes", wakes(t, client), "00:15:01")

	// The extra second keeps it from running early.
	client.TravelTo(at(t, "00:15:00"))
	work(t, client)
	equal(t, "wakes", wakes(t, client), "00:15:01")

	// A late worker still runs it. Nothing is due, so it queues nothing.
	client.TravelTo(at(t, "00:40:00"))
	work(t, client)
	client.AssertDatabaseEmpty("jobs")
}

func TestAWakeThatFindsWorkQueuesTheNextOne(t *testing.T) {
	client := newApp(t).TravelTo(at(t, "00:00:20"))
	ctx := client.Context()
	fake := httpclienttest.New(client).Respond("*", httpclienttest.Status(500))

	add(t, client, newTeam(t, client), "a.example.com")
	add(t, client, newTeam(t, client), "b.example.com")
	equal(t, "wakes", wakes(t, client), "00:01:01")

	// The jobs that adding queued are lost.
	_, err := db.Table("jobs").Where("payload", "like", "%cloud-domains.process%").Delete(ctx)
	must(t, err)
	client.Travel(6 * time.Minute)
	work(t, client)

	// The checks failed, so they are due again in five minutes.
	fake.AssertSentCount(2)
	equal(t, "wakes", wakes(t, client), "00:07:01 00:12:01")

	client.TravelTo(at(t, "00:07:01"))
	work(t, client)
	equal(t, "wakes", wakes(t, client), "00:12:01")
}

func TestAWakeIsQueuedOnlyAfterTheCallersTransactionCommits(t *testing.T) {
	client := newApp(t).TravelTo(at(t, "00:00:20"))
	ctx, team, failure := client.Context(), newTeam(t, client), errors.New("no")

	var domain *clouddomains.Domain
	addInside := func(result error) error {
		return db.Transaction(ctx, func(ctx context.Context) error {
			var err error
			domain, err = clouddomains.Add(ctx, team, "portal.example.com")
			must(t, err)
			equal(t, "wakes before the commit", wakes(t, client.WithContext(func(context.Context) context.Context { return ctx })), "")

			return result
		})
	}

	if err := addInside(failure); !errors.Is(err, failure) {
		t.Fatal(err)
	}
	equal(t, "wakes after a rollback", wakes(t, client), "")

	// The rollback left no lock behind.
	must(t, addInside(nil))
	equal(t, "wakes", wakes(t, client), "00:01:01")

	_, err := db.Table("jobs").Delete(ctx)
	must(t, err)
	client.Travel(time.Minute)
	must(t, db.Transaction(ctx, func(ctx context.Context) error { return clouddomains.Remove(ctx, domain) }))
	equal(t, "wakes after a removal", wakes(t, client), "00:02:01")
}

func TestAskingForACheckQueuesAWake(t *testing.T) {
	client := newApp(t).TravelTo(at(t, "00:00:20"))
	domain := add(t, client, newTeam(t, client), "portal.example.com")
	must(t, model.Update(client.Context(), domain, db.Values{"state": clouddomains.StateActive, "cloud_id": "domain-1"}))
	client.Travel(5 * time.Minute)

	must(t, clouddomains.Verify(client.Context(), domain))

	equal(t, "wakes", wakes(t, client), "00:01:01 00:06:01")
}

func TestAConnectionThatIgnoresDelaysDoesNotLoop(t *testing.T) {
	client := laraveltest.New(t, options(), environment, laraveltest.RefreshDatabase).TravelTo(at(t, "00:00:20"))
	ctx := client.Context()
	clouddomainstest.New(t, client)

	var domains []*clouddomains.Domain
	for _, name := range []string{"a", "b", "c"} {
		domain := add(t, client, newTeam(t, client), name+".example.com")
		client.Refresh(domain)
		equal(t, "state", domain.State, clouddomains.StatePendingDNS)
		domains = append(domains, domain)
	}

	// All of them are due at once.
	client.Travel(20 * time.Minute)
	client.Command("cloud-domains:sync").AssertSuccessful()
	for _, domain := range domains {
		client.Refresh(domain)
		equal(t, "next check", domain.NextCheckAt.UTC(), at(t, "00:25:20"))
	}

	// A check that stays due doesn't make a wake run itself again.
	_, err := model.Query[clouddomains.Domain]().WhereEq("id", domains[1].ID).
		Update(ctx, db.Values{"cloud_id": nil, "next_check_at": client.Now()})
	must(t, err)
	must(t, clouddomains.WakeFor(ctx, client.Now()))

	must(t, clouddomains.Remove(ctx, domains[0]))
	client.AssertModelMissing(domains[0])
	client.AssertNothingReported()
}
