package clouddomains_test

import (
	"errors"
	"fmt"
	"maps"
	"strconv"
	"testing"

	"go.laravel.com/db"
	"go.laravel.com/httpclienttest"
	"go.laravel.com/laraveltest"
	"go.laravel.com/model"

	clouddomains "github.com/xavizera/laravel-cloud-domains/go"
)

func TestHostnames(t *testing.T) {
	file := fixture[struct {
		Reserved []string
		Cases    []struct{ Input, Normalized, Error string }
	}](t, "hostnames.json")

	codes := map[string]error{
		"":                  nil,
		"invalid_hostname":  clouddomains.ErrInvalidHostname,
		"reserved_hostname": clouddomains.ErrReservedHostname,
	}

	for _, test := range file.Cases {
		want, known := codes[test.Error]
		if !known {
			t.Fatalf("unknown error code %q", test.Error)
		}
		got, err := clouddomains.ParseHostname(test.Input, file.Reserved)
		if got != test.Normalized || !errors.Is(err, want) {
			t.Errorf("%q: got %q and %v, want %q and %v", test.Input, got, err, test.Normalized, want)
		}
	}
}

func TestStatuses(t *testing.T) {
	file := fixture[struct {
		Cases []struct {
			Hostname *string `json:"hostname_status"`
			SSL      *string `json:"ssl_status"`
			Origin   *string `json:"origin_status"`
			State    clouddomains.State
			Reason   clouddomains.Reason
		}
	}](t, "statuses.json")

	for i, test := range file.Cases {
		state, reason := clouddomains.StateFor(test.Hostname, test.SSL, test.Origin)
		if state != test.State || deref(reason) != test.Reason {
			t.Errorf("case %d: got %s and %s, want %s and %s", i, state, deref(reason), test.State, test.Reason)
		}
	}
}

type fixtureDomain struct {
	Hostname string
	Options  domainOptions
	Owner    string
}

func TestEachOptionChangesTheCreateRequest(t *testing.T) {
	file := fixture[struct {
		Requests []struct {
			Options domainOptions
			Body    map[string]any
		}
	}](t, "options.json")

	for i, test := range file.Requests {
		t.Run(fmt.Sprintf("%d %+v", i, test.Options), func(t *testing.T) {
			client := newApp(t)
			fake := httpclienttest.New(client).Respond("*", httpclienttest.Status(500))
			domain := addWith(t, client, newTeam(t, client), "portal.example.com", test.Options.options())

			// The second worker repeats the request with only the stored row.
			must(t, clouddomains.Process(client.Context(), domain))
			stored := client.Find[clouddomains.Domain](domain.ID)
			must(t, clouddomains.Process(client.Context(), &stored))

			equal(t, "requests", len(fake.Sent()), 2)
			for _, req := range fake.Sent() {
				if !maps.Equal(req.Data(), test.Body) {
					t.Errorf("got %v, want %v", req.Data(), test.Body)
				}
				equal(t, "key", req.Header.Get("Idempotency-Key"), domain.ID.String()+"-1")
			}
		})
	}
}

func TestOptionsCannotConnectAReservedOrInvalidName(t *testing.T) {
	file := fixture[struct {
		Refused struct {
			Reserved []string
			Cases    []struct {
				fixtureDomain
				Error string
			}
		}
	}](t, "options.json")

	client := laraveltest.New(t, options(func(config *clouddomains.Config) {
		config.Reserved = file.Refused.Reserved
	}), environment, laraveltest.Env(map[string]string{"APP_URL": "https://saas.example"}), laraveltest.RefreshDatabase, laraveltest.Queue("database"))
	team := newTeam(t, client)

	for _, test := range file.Refused.Cases {
		_, err := clouddomains.AddWith(client.Context(), team, test.Hostname, test.Options.options())
		expectCode(t, fmt.Sprintf("%s with %+v", test.Hostname, test.Options), err, test.Error)
	}
}

func TestDomainsThatOverlap(t *testing.T) {
	file := fixture[struct {
		Overlaps []struct {
			Existing, Added fixtureDomain
			SameOwner       string `json:"same_owner"`
			OtherOwner      string `json:"other_owner"`
		}
	}](t, "options.json")

	client := newApp(t)
	first, second := newTeam(t, client), newTeam(t, client)
	for _, test := range file.Overlaps {
		for owner, code := range map[*Team]string{first: test.SameOwner, second: test.OtherOwner} {
			existing := addWith(t, client, first, test.Existing.Hostname, test.Existing.Options.options())
			_, err := clouddomains.AddWith(client.Context(), owner, test.Added.Hostname, test.Added.Options.options())
			expectCode(t, fmt.Sprintf("%+v after %+v, same owner %t", test.Added, test.Existing, owner == first), err, code)

			// A refused domain leaves nothing behind.
			count := 2
			if code != "" {
				count = 1
			}
			client.AssertDatabaseCount("cloud_domains", count)
			client.AssertDatabaseHas("cloud_domains", db.Values{"id": existing.ID})
			_, err = db.Table("cloud_domains").Delete(client.Context())
			must(t, err)
		}
	}
}

func TestTheDomainThatAHostResolvesTo(t *testing.T) {
	file := fixture[struct {
		Resolving []struct {
			Claims  []fixtureDomain
			Matches map[string]string
		}
	}](t, "options.json")

	for i, test := range file.Resolving {
		t.Run(strconv.Itoa(i), func(t *testing.T) {
			client := newApp(t)
			for _, claim := range test.Claims {
				team, _, err := model.FirstOrCreate[Team](client.Context(), db.Values{"id": ownerID(t, claim.Owner)}, nil)
				must(t, err)
				domain := addWith(t, client, &team, claim.Hostname, claim.Options.options())
				must(t, model.Update(client.Context(), domain, db.Values{"state": clouddomains.StateActive}))
			}
			for host, want := range test.Matches {
				got := ""
				if domain := resolve(t, client, host); domain != nil {
					got = domain.Hostname
				}
				equal(t, host, got, want)
			}
		})
	}
}
