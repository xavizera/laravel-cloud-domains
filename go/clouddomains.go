// Package clouddomains connects your customers' domains to your application on
// Laravel Cloud.
//
// Install it in laravel.Options, and list the models that own domains:
//
//	Packages: []laravel.Package{clouddomains.New()},
//	Morphs:   []any{models.Team{}},
//
// Then add a domain, show its DNSRecords to the customer, and resolve requests
// once it's active:
//
//	domain, err := clouddomains.Add(ctx, &team, "portal.example.com")
//	domain, err := clouddomains.Resolve(ctx, r.Hostname())
package clouddomains

import (
	"context"
	"errors"
	"fmt"
	"net/url"
	"reflect"
	"slices"
	"strings"

	laravel "go.laravel.com"
	"go.laravel.com/date"
	"go.laravel.com/db"
	"go.laravel.com/model"
	"go.laravel.com/schedule"

	"github.com/xavizera/laravel-cloud-domains/go/internal/cloud"
	"github.com/xavizera/laravel-cloud-domains/go/migrations"
)

// The errors that a customer can cause. Their messages are fit to show.
var (
	ErrInvalidHostname     = errors.New("This is not a valid domain name.")
	ErrReservedHostname    = errors.New("This domain name is reserved.")
	ErrHostnameUnavailable = errors.New("This domain name is not available.")
)

// ErrNotConfigured means that a setting is missing. Check for it with
// errors.Is, because the errors that the package returns name the setting.
var ErrNotConfigured = errors.New("set LARAVEL_CLOUD_API_TOKEN and LARAVEL_CLOUD_ENVIRONMENT_ID")

// missingSettings names the settings that are missing.
type missingSettings string

func (m missingSettings) Error() string { return "set " + string(m) }

func (missingSettings) Is(target error) bool { return target == ErrNotConfigured }

// Config is the package's settings.
type Config struct {
	// Token is a Laravel Cloud API token. Limit it to one environment, and give
	// it only the permissions environment.view and environment_domain.create,
	// .edit, and .delete. LARAVEL_CLOUD_API_TOKEN sets it.
	Token string
	// Environment is the ID of the environment that serves your customers'
	// domains. LARAVEL_CLOUD_ENVIRONMENT_ID sets it. Without that, the package
	// looks for the ID of the environment it runs in, in LARAVEL_CLOUD_ENV_UUID.
	Environment string
	// Reserved lists hostnames that customers may not add. Use *.example.com to
	// reserve every subdomain. The host of APP_URL and every *.laravel.cloud
	// host are always reserved.
	Reserved []string
	// QueueConnection and Queue are where the package's jobs go, or empty for
	// your application's defaults. CLOUD_DOMAINS_QUEUE_CONNECTION and
	// CLOUD_DOMAINS_QUEUE set them.
	QueueConnection, Queue string
}

// CloudDomains is the package. Install it with laravel.Options.Packages.
type CloudDomains struct {
	configure []func(config *Config)
	config    Config
	// ownHosts are the application's own hosts, which nobody can ever claim.
	// reserved adds the ones that the settings reserve.
	ownHosts, reserved []string
	cloud              cloud.API
}

// New returns the package. Each configure function changes the settings that
// the package read from the environment.
func New(configure ...func(config *Config)) *CloudDomains {
	return &CloudDomains{configure: configure}
}

// Register installs the package in an application.
func (c *CloudDomains) Register(app *laravel.Registrar) error {
	env := app.Env()
	c.config = Config{
		Token:           env.String("LARAVEL_CLOUD_API_TOKEN"),
		Environment:     env.String("LARAVEL_CLOUD_ENVIRONMENT_ID", env.String("LARAVEL_CLOUD_ENV_UUID")),
		QueueConnection: env.String("CLOUD_DOMAINS_QUEUE_CONNECTION"),
		Queue:           env.String("CLOUD_DOMAINS_QUEUE"),
	}
	for _, change := range c.configure {
		change(&c.config)
	}
	if strings.TrimSpace(c.config.Token) == "" {
		c.config.Token = ""
	}
	if strings.TrimSpace(c.config.Environment) == "" {
		c.config.Environment = ""
	}

	c.ownHosts = []string{"*.laravel.cloud"}
	if app, err := url.Parse(app.Config().App.URL); err == nil && app.Hostname() != "" {
		c.ownHosts = append(c.ownHosts, app.Hostname())
	}
	c.reserved = slices.Concat(c.ownHosts, c.config.Reserved)
	c.cloud = cloud.NewClient(c.config.Token)

	app.Services(c)
	app.Migrations(migrations.All...)
	app.Jobs(processDomain{}, refreshDomain{}, pollDomains{}, wakeDomains{})
	app.Commands(&syncCommand{domains: c}, &statusCommand{domains: c}, &pruneCommand{domains: c})
	app.Schedule(func(_ context.Context, s *schedule.Schedule) {
		s.Call("cloud-domains:sync", c.sync).Hourly()
	})

	return nil
}

// From returns the package that ctx's application installed.
func From(ctx context.Context) *CloudDomains { return laravel.ServicesOf[*CloudDomains](ctx) }

// Fake replaces Laravel Cloud, and returns the steps that a worker would run.
// It's for the clouddomainstest package, which your tests should use instead.
func (c *CloudDomains) Fake(api cloud.API) (process func(context.Context, *Domain) error, poll func(context.Context) error) {
	c.cloud = api
	if c.config.Token == "" {
		c.config.Token = "fake"
	}
	if c.config.Environment == "" {
		c.config.Environment = "fake"
	}

	return c.process, c.poll
}

// Add adds a hostname for a saved owner and queues its setup, or returns the
// domain if the owner already has it. The first owner to add a hostname holds
// it until they remove it.
//
// It returns ErrInvalidHostname, ErrReservedHostname, or ErrHostnameUnavailable
// for a hostname that the owner can't have.
func Add[T any, P interface {
	*T
	Owner
}](ctx context.Context, owner P, hostname string) (*Domain, error) {
	ownerType, ownerID := identify((*T)(owner))
	if ownerID == "" {
		return nil, errors.New("clouddomains: save the owner before you add a domain")
	}

	return From(ctx).add(ctx, ownerType, ownerID, hostname)
}

// For returns a query of an owner's domains:
//
//	domains, err := clouddomains.For(&team).OrderBy("hostname").Get(ctx)
func For[T any, P interface {
	*T
	Owner
}](owner P) *model.Builder[Domain] {
	ownerType, ownerID := identify((*T)(owner))

	return model.Query[Domain]().WhereEq("owner_type", ownerType).WhereEq("owner_id", ownerID)
}

// identify returns an empty ID for an owner that isn't saved.
func identify[T any](owner *T) (ownerType, ownerID string) {
	key := model.Keys([]T{*owner})[0]
	if reflect.ValueOf(key).IsZero() {
		return model.MorphName[T](), ""
	}

	return model.MorphName[T](), fmt.Sprint(key)
}

// Resolve returns the active domain for a request's host with its Owner loaded,
// or nil if there is none. It reads only the database, and not even that for
// the host of APP_URL and *.laravel.cloud.
func Resolve(ctx context.Context, hostname string) (*Domain, error) {
	// Hostnames in Config.Reserved still need the query, because one may have
	// connected before it was reserved.
	hostname, err := parseHostname(hostname, From(ctx).ownHosts)
	if err != nil {
		return nil, nil
	}

	domain, err := model.Query[Domain]().
		With("owner").
		WhereEq("hostname", hostname).
		WhereEq("state", StateActive).
		First(ctx)
	if db.IsNotFound(err) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	if domain.Owner == nil {
		return nil, nil
	}

	return &domain, nil
}

// Verify queues a check of the domain, for when the customer asks for one. If
// its setup failed, this starts the setup again.
func Verify(ctx context.Context, domain *Domain) error {
	return From(ctx).requestCheck(ctx, domain)
}

// Remove stops resolving the domain now, and queues its removal from Laravel
// Cloud. The hostname is free again after that. Removing a domain twice is fine.
func Remove(ctx context.Context, domain *Domain) error {
	return From(ctx).requestRemoval(ctx, domain)
}

func (c *CloudDomains) configured() error {
	var missing []string
	if c.config.Token == "" {
		missing = append(missing, "LARAVEL_CLOUD_API_TOKEN")
	}
	if c.config.Environment == "" {
		missing = append(missing, "LARAVEL_CLOUD_ENVIRONMENT_ID")
	}
	if len(missing) == 0 {
		return nil
	}

	return missingSettings(strings.Join(missing, " and "))
}

func (c *CloudDomains) add(ctx context.Context, ownerType, ownerID, hostname string) (*Domain, error) {
	hostname, err := parseHostname(hostname, c.reserved)
	if err != nil {
		return nil, err
	}
	if err := c.configured(); err != nil {
		return nil, err
	}

	now := date.Now(ctx)
	domain, created, err := model.FirstOrCreate[Domain](ctx, db.Values{"hostname": hostname}, db.Values{
		"owner_type":     ownerType,
		"owner_id":       ownerID,
		"state":          StateProvisioning,
		"environment_id": c.config.Environment,
		"attempt":        1,
		"next_check_at":  now,
	})
	if err != nil {
		return nil, err
	}
	if created {
		if err := c.dispatch(ctx, processDomain{DomainID: domain.ID.String()}); err != nil {
			return &domain, err
		}

		return &domain, c.wakeFor(ctx, now)
	}
	if domain.OwnerType != ownerType || domain.OwnerID != ownerID || domain.State == StateRemoving {
		return nil, ErrHostnameUnavailable
	}

	return &domain, nil
}
