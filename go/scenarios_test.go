package clouddomains_test

import (
	"context"
	"encoding/json"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"
	"uuid"

	laravel "go.laravel.com"
	"go.laravel.com/db"
	"go.laravel.com/httpclienttest"
	"go.laravel.com/laraveltest"
	"go.laravel.com/model"

	clouddomains "github.com/xavizera/laravel-cloud-domains/go"
)

type claim struct {
	State         clouddomains.State         `json:"state"`
	Reason        clouddomains.Reason        `json:"reason"`
	OperatorError clouddomains.OperatorError `json:"operator_error"`
}

type step struct {
	Add *struct {
		Owner, Hostname, As, Error string
		Options                    domainOptions
	}
	Cloud  map[string][]any
	Sync   bool
	Work   bool
	Verify string
	Remove string
	Orphan string

	Environment string
	Travel      int
	Expect      *struct {
		Claims     map[string]*claim
		Statuses   map[string][3]*string
		Records    map[string][]string
		ResolvesTo map[string]*string `json:"resolves_to"`
		Events     []string
		Requests   []string
		Keys       *int
		Same       []string
	}
}

type scenario struct {
	*testing.T
	client    *laraveltest.Client
	responses map[string][]any
	events    []string
	requests  []string
	keys      map[string]bool
	claims    map[string]uuid.UUID
}

func TestScenarios(t *testing.T) {
	file := fixture[struct {
		Environment string
		Scenarios   []struct {
			Name  string
			Steps []json.RawMessage
		}
	}](t, "scenarios.json")

	for _, test := range file.Scenarios {
		t.Run(test.Name, func(t *testing.T) {
			s := &scenario{T: t, responses: map[string][]any{}, keys: map[string]bool{}, claims: map[string]uuid.UUID{}}
			s.client = newApp(t, laraveltest.OptionFunc(func(_ testing.TB, options *laravel.Options) {
				options.Listeners = []laravel.Listener{
					listen[clouddomains.DomainPreVerified](s, "DomainPreVerified"),
					listen[clouddomains.DomainActivated](s, "DomainActivated"),
					listen[clouddomains.DomainDeactivated](s, "DomainDeactivated"),
					listen[clouddomains.DomainNeedsAttention](s, "DomainNeedsAttention"),
					listen[clouddomains.DomainNeedsOperator](s, "DomainNeedsOperator"),
					listen[clouddomains.DomainRemoved](s, "DomainRemoved"),
				}
			}))
			s.client.TravelTo(time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC))
			clouddomains.SetEnvironment(s.client.Context(), file.Environment)
			httpclienttest.New(s.client).Respond("*", httpclienttest.AnswerFunc(s.respond))

			for i, raw := range test.Steps {
				var next step
				decoder := json.NewDecoder(strings.NewReader(string(raw)))
				decoder.DisallowUnknownFields()
				must(t, decoder.Decode(&next))
				t.Logf("step %d: %s", i+1, raw)
				s.run(next)
				if t.Failed() {
					t.FailNow()
				}
			}

			for operation, unused := range s.responses {
				if len(unused) > 0 {
					t.Errorf("unused %s responses: %v", operation, unused)
				}
			}
		})
	}
}

func listen[E any](s *scenario, name string) laravel.Listener {
	return laravel.Listen(func(context.Context, E) error {
		s.events = append(s.events, name)

		return nil
	})
}

func (s *scenario) respond(req *httpclienttest.Request) httpclienttest.Answer {
	name := operation(req)
	s.requests = append(s.requests, name)
	if name == "create" {
		s.keys[req.Header.Get("Idempotency-Key")] = true
	}

	if len(s.responses[name]) == 0 {
		s.Errorf("a %s request had no queued response", name)

		return httpclienttest.Status(500)
	}
	response := s.responses[name][0]
	s.responses[name] = s.responses[name][1:]

	if status, ok := response.(float64); ok {
		return httpclienttest.Status(int(status))
	}
	if response == "timeout" {
		return httpclienttest.FailedConnection()
	}

	return cloudAnswer(s.T, response.(string))
}

func (s *scenario) run(next step) {
	ctx := s.client.Context()

	switch {
	case next.Add != nil:
		s.add(next)
	case next.Cloud != nil:
		for operation, responses := range next.Cloud {
			s.responses[operation] = append(s.responses[operation], responses...)
		}
	case next.Sync:
		s.client.Command("cloud-domains:sync").AssertSuccessful()
		work(s.T, s.client)
	case next.Work:
		work(s.T, s.client)
	case next.Verify != "":
		domain := s.client.Find[clouddomains.Domain](s.claims[next.Verify])
		must(s.T, clouddomains.Verify(ctx, &domain))
		work(s.T, s.client)
	case next.Remove != "":
		domain := s.client.Find[clouddomains.Domain](s.claims[next.Remove])
		must(s.T, clouddomains.Remove(ctx, &domain))
		work(s.T, s.client)
	case next.Orphan != "":
		_, err := model.Destroy[Team](ctx, ownerID(s.T, next.Orphan))
		must(s.T, err)
	case next.Environment != "":
		clouddomains.SetEnvironment(ctx, next.Environment)
	case next.Travel != 0:
		s.client.Travel(time.Duration(next.Travel) * time.Minute)
	case next.Expect != nil:
		s.expect(next)
	default:
		s.Fatal("this step does nothing")
	}
}

func (s *scenario) add(next step) {
	ctx := s.client.Context()
	id := ownerID(s.T, next.Add.Owner)
	team, _, err := model.FirstOrCreate[Team](ctx, db.Values{"id": id}, nil)
	must(s.T, err)

	domain, err := clouddomains.AddWith(ctx, &team, next.Add.Hostname, next.Add.Options.options())
	expectCode(s.T, next.Add.Hostname, err, next.Add.Error)
	if err == nil && next.Add.As != "" {
		s.claims[next.Add.As] = domain.ID
	}
}

func (s *scenario) expect(next step) {
	ctx, want := s.client.Context(), next.Expect

	if want.Same != nil {
		for _, name := range want.Same {
			equal(s.T, "claim "+name, s.claims[name], s.claims[want.Same[0]])
		}

		return
	}

	for name, state := range want.Claims {
		domain, err := model.Find[clouddomains.Domain](ctx, s.claims[name])
		if db.IsNotFound(err) {
			if state != nil {
				s.Errorf("claim %s is gone", name)
			}

			continue
		}
		must(s.T, err)
		got := claim{domain.State, deref(domain.Reason), deref(domain.OperatorError)}
		if state == nil || got != *state {
			s.Errorf("claim %s: got %+v, want %+v", name, got, state)
		}
	}

	for name, statuses := range want.Statuses {
		domain, err := model.Find[clouddomains.Domain](ctx, s.claims[name])
		must(s.T, err)
		got := [3]*string{domain.HostnameStatus, domain.SSLStatus, domain.OriginStatus}
		if !reflect.DeepEqual(got, statuses) {
			s.Errorf("claim %s: got statuses %v, want %v", name, texts(got), texts(statuses))
		}
	}

	for name, purposes := range want.Records {
		domain, err := model.Find[clouddomains.Domain](ctx, s.claims[name])
		must(s.T, err)
		got := []string{}
		for _, record := range domain.DNSRecords {
			got = append(got, record.Purpose)
		}
		if !slices.Equal(got, purposes) {
			s.Errorf("claim %s: got records %v, want %v", name, got, purposes)
		}
	}

	for hostname, owner := range want.ResolvesTo {
		got := ""
		if domain := resolve(s.T, s.client, hostname); domain != nil {
			got = domain.OwnerType + ":" + domain.OwnerID
		}
		equal(s.T, "owner of "+hostname, got, deref(owner))
	}

	if !slices.Equal(s.events, want.Events) {
		s.Errorf("events: got %v, want %v", s.events, want.Events)
	}
	if !slices.Equal(s.requests, want.Requests) {
		s.Errorf("requests: got %v, want %v", s.requests, want.Requests)
	}
	if want.Keys != nil {
		equal(s.T, "idempotency keys", len(s.keys), *want.Keys)
	}
	s.events, s.requests = nil, nil
}

// texts shows the statuses of a claim, with "null" for those that aren't set.
func texts(statuses [3]*string) (shown [3]string) {
	for i, status := range statuses {
		shown[i] = "null"
		if status != nil {
			shown[i] = *status
		}
	}

	return shown
}

func ownerID(t *testing.T, owner string) int64 {
	t.Helper()
	id, err := strconv.ParseInt(strings.TrimPrefix(owner, "team:"), 10, 64)
	must(t, err)

	return id
}
