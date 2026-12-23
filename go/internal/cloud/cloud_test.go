package cloud_test

import (
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/httpclienttest"
	"go.laravel.com/laraveltest"

	"github.com/xavizera/laravel-cloud-domains/go/internal/cloud"
)

func fixture[T any](t *testing.T, name string) T {
	t.Helper()
	var decoded T
	contents, err := os.ReadFile(filepath.Join("..", "..", "..", "shared", "fixtures", name))
	if errors.Is(err, fs.ErrNotExist) {
		t.Skip("the shared fixtures are only in the repository")
	}
	if err == nil {
		err = json.Unmarshal(contents, &decoded)
	}
	if err != nil {
		t.Fatal(err)
	}

	return decoded
}

func TestErrors(t *testing.T) {
	file := fixture[struct {
		Cases []struct {
			Operation, Action, Code, Field string
			Status                         any
		}
	}](t, "errors.json")

	for _, test := range file.Cases {
		status, _ := test.Status.(float64)
		got := cloud.ActionFor(test.Operation, int(status), test.Code, test.Field == "name")
		if string(got) != test.Action {
			t.Errorf("%+v: got %s", test, got)
		}
	}
}

func TestDNSRecords(t *testing.T) {
	file := fixture[struct {
		Cases []struct {
			Name   string
			Input  map[string]any
			Output []cloud.Record
		}
	}](t, "dns-records.json")

	for _, test := range file.Cases {
		if got := cloud.ParseRecords(test.Input); !slices.Equal(got, test.Output) {
			t.Errorf("%s: got %v, want %v", test.Name, got, test.Output)
		}
	}
}

func newApp(t *testing.T) (*laraveltest.Client, *httpclienttest.Fake) {
	client := laraveltest.New(t, laravel.Options{})

	return client, httpclienttest.New(client).PreventStrayRequests()
}

func TestTheCreateRequestMatchesTheSpecification(t *testing.T) {
	client, fake := newApp(t)
	fake.Respond("*", httpclienttest.JSON(fixture[any](t, "cloud/domain-pending.json")))

	result := cloud.NewClient("secret").Create(client.Context(), "env-1", cloud.NewDomain{Hostname: "portal.example.com", Cloudflare: "none"}, "claim-1")
	if result.Domain() == nil {
		t.Fatalf("got %+v", result)
	}

	fake.AssertSent(func(req *httpclienttest.Request) bool {
		data := req.Data()
		redirect, sent := data["www_redirect"]

		return req.Method == "POST" &&
			req.URL == "https://cloud.laravel.com/api/environments/env-1/domains" &&
			req.HasHeader("Idempotency-Key", "claim-1") &&
			req.HasHeader("Authorization", "Bearer secret") &&
			len(data) == 6 && sent && redirect == nil &&
			data["name"] == "portal.example.com" &&
			data["wildcard_enabled"] == false &&
			data["allow_downtime"] == true &&
			data["cloudflare_strategy"] == "none" &&
			data["verification_method"] == "real_time"
	})
}

func TestAnUnreadableResponseIsTriedAgain(t *testing.T) {
	for name, body := range map[string]string{
		"html":                    "<html></html>",
		"empty":                   "",
		"no data":                 `{"message":"ok"}`,
		"a domain without an ID":  `{"data":[{"attributes":{}}]}`,
		"a list instead of a map": `[]`,
	} {
		t.Run(name, func(t *testing.T) {
			client, fake := newApp(t)
			fake.Respond("*", httpclienttest.Text(body))
			api := cloud.NewClient("secret")

			if got := api.List(client.Context(), "env-1").Action; got != cloud.Retry {
				t.Errorf("list: got %s", got)
			}
			if got := api.Create(client.Context(), "env-1", cloud.NewDomain{Hostname: "portal.example.com"}, "key").Action; got != cloud.Retry {
				t.Errorf("create: got %s", got)
			}
		})
	}
}

func TestResponsesBecomeActions(t *testing.T) {
	client, fake := newApp(t)
	fake.Respond("*", httpclienttest.NewSequence(
		httpclienttest.JSON(fixture[any](t, "cloud/error-hostname.json")).WithStatus(422),
		httpclienttest.JSON(fixture[any](t, "cloud/error-key-unavailable.json")).WithStatus(409),
		httpclienttest.FailedConnection(),
		httpclienttest.Status(302).WithHeader("Location", "https://example.com"),
		httpclienttest.Status(429).WithHeader("Retry-After", "900"),
	))
	api := cloud.NewClient("secret")

	for _, want := range []cloud.Action{cloud.RetryLimited, cloud.Find, cloud.Retry, cloud.Operator, cloud.Retry} {
		result := api.Create(client.Context(), "env-1", cloud.NewDomain{Hostname: "portal.example.com"}, "key")
		if result.Action != want {
			t.Errorf("got %+v, want %s", result, want)
		}
		if result.Status == 429 && result.RetryAfter != 15*time.Minute {
			t.Errorf("got Retry-After %s", result.RetryAfter)
		}
	}
	fake.AssertSentCount(5)
}

func TestAListCanEndOnPage100(t *testing.T) {
	client, fake := newApp(t)
	fake.Respond("*page=100", httpclienttest.JSON(map[string]any{"data": []any{}}))
	fake.Respond("*", httpclienttest.JSON(map[string]any{"data": []any{}, "links": map[string]any{"next": "more"}}))

	if got := cloud.NewClient("secret").List(client.Context(), "env-1").Action; got != cloud.OK {
		t.Errorf("got %s", got)
	}
	fake.AssertSentCount(100)
}
