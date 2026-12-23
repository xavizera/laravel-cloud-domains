// Package cloud sends the Laravel Cloud requests that clouddomains needs.
//
// Every response becomes a Result, so response bodies and tokens never reach
// logs or errors.
package cloud

import (
	"context"
	"slices"
	"strings"
	"time"
)

// API is the part of the Laravel Cloud API that the package uses.
type API interface {
	Create(ctx context.Context, environment string, domain NewDomain, idempotencyKey string) Result
	// List returns every domain in the environment, including those that the
	// package didn't create.
	List(ctx context.Context, environment string) Result
	Get(ctx context.Context, id string) Result
	Verify(ctx context.Context, id string) Result
	Delete(ctx context.Context, id string) Result
}

// Action is what to do with the result of a request.
type Action string

// The actions, as shared/specifications/cloud-api.md describes them.
const (
	OK              Action = "ok"
	Retry           Action = "retry"
	RetryLimited    Action = "retry_limited"
	Find            Action = "find"
	ConfirmMissing  Action = "confirm_missing"
	Operator        Action = "operator"
	PaginationLimit Action = "pagination_limit"
	Ignore          Action = "ignore"
)

// Result is the outcome of a request.
type Result struct {
	Action  Action
	Domains []Domain
	// Status is the HTTP status, or 0 if no response arrived.
	Status     int
	RetryAfter time.Duration
}

// Domain returns the domain of a request that answers with one, or nil.
func (r Result) Domain() *Domain {
	if r.Action != OK || len(r.Domains) == 0 {
		return nil
	}

	return &r.Domains[0]
}

// FindByID returns the domain with the given ID, or nil.
func (r Result) FindByID(id string) *Domain {
	return r.find(func(d Domain) bool { return d.ID == id })
}

// FindByName returns the domain with the given normalized hostname, or nil.
func (r Result) FindByName(name string) *Domain {
	return r.find(func(d Domain) bool { return strings.ToLower(d.Name) == name })
}

func (r Result) find(match func(Domain) bool) *Domain {
	if i := slices.IndexFunc(r.Domains, match); i >= 0 {
		return &r.Domains[i]
	}

	return nil
}

// NewDomain is a domain to create, with its options as clouddomains stores them.
type NewDomain struct {
	Hostname     string
	ZeroDowntime bool
	Cloudflare   string
	// WWWRedirect is nil for none.
	WWWRedirect *string
	Wildcard    bool
}

// Domain is a domain as Laravel Cloud describes it.
type Domain struct {
	ID, Name, Stage string
	// Host is the hostname itself.
	Host
	// WWW and Wildcard are empty when the response had none, as in lists.
	WWW, Wildcard Host
}

// Host is what Laravel Cloud says about one of the names of a domain.
type Host struct {
	// The statuses are nil when the response had none.
	HostnameStatus, SSLStatus, OriginStatus *string
	// Records is nil when the response had no records, as in lists.
	Records []Record
}

// Record is a DNS record that the customer has to publish.
type Record struct {
	Type, Name, Value, Purpose string
}

// ParseDomain reads a domain from a decoded API resource.
func ParseDomain(resource any) (Domain, bool) {
	object, _ := resource.(map[string]any)
	attributes, ok := object["attributes"].(map[string]any)
	id := text(object["id"])
	if !ok || id == "" {
		return Domain{}, false
	}

	return Domain{
		ID:       id,
		Name:     text(attributes["name"]),
		Stage:    text(attributes["stage"]),
		Host:     parseHost(attributes),
		WWW:      parseHost(attributes["www"]),
		Wildcard: parseHost(attributes["wildcard"]),
	}, true
}

func parseHost(value any) Host {
	object, _ := value.(map[string]any)
	host := Host{
		HostnameStatus: optional(object["hostname_status"]),
		SSLStatus:      optional(object["ssl_status"]),
		OriginStatus:   optional(object["origin_status"]),
	}
	if records, ok := object["dns_records"].(map[string]any); ok {
		host.Records = ParseRecords(records)
	}

	return host
}

// ParseRecords lists the records to show to the customer, in a stable order.
func ParseRecords(records map[string]any) []Record {
	parsed := []Record{}
	add := func(value any, purpose string) {
		object, _ := value.(map[string]any)
		record := Record{text(object["type"]), text(object["name"]), text(object["value"]), purpose}
		if record.Type != "" && record.Name != "" && record.Value != "" {
			parsed = append(parsed, record)
		}
	}

	add(records["pre_verification"], "ownership")
	certificates, _ := records["ssl"].([]any)
	for _, certificate := range certificates {
		add(certificate, "certificate")
	}
	add(records["dcv"], "certificate")
	if records["origin"] != nil {
		add(records["origin"], "origin")
	} else {
		add(records["origin_cname"], "origin")
	}

	return parsed
}

func text(value any) string {
	s, _ := value.(string)

	return s
}

func optional(value any) *string {
	if s, ok := value.(string); ok {
		return &s
	}

	return nil
}
