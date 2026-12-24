package clouddomains_test

import (
	"context"
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
	"uuid"

	laravel "go.laravel.com"
	"go.laravel.com/db"
	"go.laravel.com/db/mysql"
	"go.laravel.com/db/postgres"
	"go.laravel.com/db/sqlite"
	"go.laravel.com/httpclienttest"
	"go.laravel.com/laraveltest"
	"go.laravel.com/model"
	"go.laravel.com/queue"
	"go.laravel.com/schema"

	clouddomains "github.com/xavizera/laravel-cloud-domains/go"
)

const secret = "secret-api-token"

type Team struct {
	model.Model

	ID   int64
	Name *string
}

// Site has a UUID key and a morph name of its own.
type Site struct {
	model.Model

	ID uuid.UUID
}

func (*Site) OwnsDomains()     {}
func (Site) MorphName() string { return "website" }

func (*Team) OwnsDomains() {}

// Account has keys that look the same as a team's.
type Account struct {
	model.Model

	ID int64
}

func (Account) TableName() string { return "teams" }
func (*Account) OwnsDomains()     {}

func databaseURL() string {
	if url := os.Getenv("TEST_DATABASE_URL"); url != "" {
		return url
	}

	return "sqlite::memory:"
}

func options(configure ...func(*clouddomains.Config)) laravel.Options {
	return laravel.Options{
		Drivers:  []db.Driver{sqlite.Driver, postgres.Driver, mysql.Driver},
		Packages: []laravel.Package{clouddomains.New(configure...)},
		Morphs:   []any{Team{}, Site{}, Account{}},
		Migrations: []db.Migration{{Name: "2025_01_01_000000_create_application_tables", Run: func(ctx context.Context) error {
			if err := queue.CreateTables(ctx); err != nil {
				return err
			}

			if err := schema.Create(ctx, "sites", func(table *schema.Blueprint) { table.UUID("id").Primary() }); err != nil {
				return err
			}

			return schema.Create(ctx, "teams", func(table *schema.Blueprint) {
				table.ID()
				table.String("name").Nullable()
			})
		}}},
	}
}

var environment = laraveltest.Env(map[string]string{
	"APP_URL":                      "https://app.example.net",
	"DATABASE_URL":                 databaseURL(),
	"LARAVEL_CLOUD_API_TOKEN":      secret,
	"LARAVEL_CLOUD_ENVIRONMENT_ID": "env-1",
})

// newApp queues jobs in the database, so that each test decides when they run.
func newApp(t testing.TB, with ...laraveltest.Option) *laraveltest.Client {
	t.Helper()

	return laraveltest.New(t, options(), append([]laraveltest.Option{
		environment, laraveltest.RefreshDatabase, laraveltest.Queue("database"),
	}, with...)...)
}

func work(t testing.TB, client *laraveltest.Client) {
	t.Helper()
	client.Command("queue:work --stop-when-empty").AssertSuccessful()
	client.AssertDatabaseEmpty("failed_jobs")
	client.AssertNothingReported()
}

// wakes lists the times at which the queued wakes run.
func wakes(t testing.TB, client *laraveltest.Client) string {
	t.Helper()
	times, err := db.Table("jobs").
		Where("payload", "like", "%cloud-domains.wake%").
		OrderBy("available_at").
		Pluck[time.Time](client.Context(), "available_at")
	must(t, err)

	shown := make([]string, len(times))
	for i, at := range times {
		shown[i] = at.UTC().Format(time.TimeOnly)
	}

	return strings.Join(shown, " ")
}

// at returns a time on the day that the tests travel to.
func at(t testing.TB, clock string) time.Time {
	t.Helper()
	parsed, err := time.Parse(time.DateTime, "2026-01-01 "+clock)
	must(t, err)

	return parsed
}

func newTeam(t testing.TB, client *laraveltest.Client) *Team {
	t.Helper()
	team := &Team{}
	must(t, model.Create(client.Context(), team))

	return team
}

func add(t testing.TB, client *laraveltest.Client, team *Team, hostname string) *clouddomains.Domain {
	t.Helper()
	domain, err := clouddomains.Add(client.Context(), team, hostname)
	must(t, err)

	return domain
}

func addWith(t testing.TB, client *laraveltest.Client, team *Team, hostname string, options clouddomains.Options) *clouddomains.Domain {
	t.Helper()
	domain, err := clouddomains.AddWith(client.Context(), team, hostname, options)
	must(t, err)

	return domain
}

func resolve(t testing.TB, client *laraveltest.Client, hostname string) *clouddomains.Domain {
	t.Helper()
	domain, err := clouddomains.Resolve(client.Context(), hostname)
	must(t, err)

	return domain
}

func must(t testing.TB, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func equal[T comparable](t testing.TB, what string, got, want T) {
	t.Helper()
	if got != want {
		t.Fatalf("%s: got %v, want %v", what, got, want)
	}
}

func deref[T any](p *T) T {
	if p == nil {
		return *new(T)
	}

	return *p
}

// domainOptions are a domain's options in the fixtures.
type domainOptions struct {
	ZeroDowntime bool                     `json:"zero_downtime"`
	Cloudflare   clouddomains.Cloudflare  `json:"cloudflare"`
	WWWRedirect  clouddomains.WWWRedirect `json:"www_redirect"`
	Wildcard     bool                     `json:"wildcard"`
}

func (o domainOptions) options() clouddomains.Options { return clouddomains.Options(o) }

// expectCode checks an error against its code in the fixtures.
func expectCode(t testing.TB, what string, err error, code string) {
	t.Helper()
	want, known := map[string]error{
		"":                     nil,
		"hostname_unavailable": clouddomains.ErrHostnameUnavailable,
		"invalid_hostname":     clouddomains.ErrInvalidHostname,
		"reserved_hostname":    clouddomains.ErrReservedHostname,
	}[code]
	if !known {
		t.Fatalf("unknown error code %q", code)
	}
	if !errors.Is(err, want) {
		t.Fatalf("%s: got error %v, want %q", what, err, code)
	}
}

// fixture reads a file from the monorepo. The module doesn't include it.
func fixture[T any](t testing.TB, path string) T {
	t.Helper()
	var decoded T
	contents, err := os.ReadFile(filepath.Join("..", "shared", "fixtures", path))
	if errors.Is(err, fs.ErrNotExist) {
		t.Skip("the shared fixtures are only in the repository")
	}
	must(t, err)
	must(t, json.Unmarshal(contents, &decoded))

	return decoded
}

func cloudAnswer(t testing.TB, name string) httpclienttest.Response {
	t.Helper()
	answer := httpclienttest.JSON(fixture[any](t, "cloud/"+name+".json"))
	switch name {
	case "error-hostname":
		return answer.WithStatus(422)
	case "error-key-unavailable":
		return answer.WithStatus(409)
	default:
		return answer
	}
}

func cloudID(t testing.TB, name string) string {
	t.Helper()

	return fixture[struct{ Data struct{ ID string } }](t, "cloud/"+name+".json").Data.ID
}

func operation(req *httpclienttest.Request) string {
	path := strings.Split(req.URL, "?")[0]
	switch {
	case req.Method == "POST" && strings.HasSuffix(path, "/verify"):
		return "verify"
	case req.Method == "POST":
		return "create"
	case req.Method == "DELETE":
		return "delete"
	case strings.Contains(path, "/api/environments/"):
		return "list"
	default:
		return "get"
	}
}
