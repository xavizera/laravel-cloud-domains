package clouddomains

import (
	"database/sql/driver"
	"encoding/json"
	"fmt"
	"time"
	"uuid"

	"go.laravel.com/model"
)

// State is where a domain is in its lifecycle.
type State string

// The states of a domain. Only active and pre-verified domains resolve.
const (
	// StateProvisioning means that the domain is being created on Laravel Cloud.
	StateProvisioning State = "provisioning"
	// StatePreVerifying means that the customer has to publish the ownership
	// and certificate records in DNSRecords. Only zero downtime domains have it.
	StatePreVerifying State = "pre_verifying"
	// StatePreVerified means that the domain is verified and resolves, so the
	// customer can publish the origin records in DNSRecords. Only zero downtime
	// domains have it.
	StatePreVerified State = "pre_verified"
	// StatePendingDNS means that the customer has to publish DNSRecords.
	StatePendingDNS State = "pending_dns"
	// StatePendingTLS means that DNS is correct and the certificate is on its way.
	StatePendingTLS State = "pending_tls"
	// StateActive means that the domain is ready to serve.
	StateActive State = "active"
	// StateNeedsAttention means that setup failed. Reason tells why.
	StateNeedsAttention State = "needs_attention"
	// StateRemoving means that the domain is being deleted from Laravel Cloud.
	StateRemoving State = "removing"
)

var states = []State{
	StateProvisioning, StatePreVerifying, StatePreVerified, StatePendingDNS, StatePendingTLS,
	StateActive, StateNeedsAttention, StateRemoving,
}

// Cloudflare is how a customer uses Cloudflare for a domain.
type Cloudflare string

// The ways to use Cloudflare. Leaving the option out means CloudflareNone.
const (
	CloudflareNone Cloudflare = "none"
	// CloudflareDNS means that Cloudflare hosts the DNS.
	CloudflareDNS Cloudflare = "dns"
	// CloudflareProxy means that Cloudflare hosts the DNS and proxies the
	// hostname.
	CloudflareProxy Cloudflare = "proxy"
)

// WWWRedirect connects www. before a hostname too, and redirects one of the
// two names to the other.
type WWWRedirect string

// The directions of a redirect.
const (
	RootToWWW WWWRedirect = "root_to_www"
	WWWToRoot WWWRedirect = "www_to_root"
)

// Options are what an owner chooses when they add a domain. They can't change
// afterwards: remove the domain and add it again.
type Options struct {
	// ZeroDowntime verifies the domain before the customer switches their DNS.
	// Show them DNSRecords, wait for DomainPreVerified, then show them again.
	ZeroDowntime bool
	// Cloudflare is empty for none.
	Cloudflare Cloudflare
	// WWWRedirect is empty for none.
	WWWRedirect WWWRedirect
	// Wildcard also connects the subdomains of the hostname. No other owner can
	// add a hostname below it.
	Wildcard bool
}

// Reason is a problem that the customer can act on.
type Reason string

// The reasons a domain needs attention.
const (
	// ReasonHostnameUnavailable means that Laravel Cloud refused the hostname,
	// usually because it's connected elsewhere.
	ReasonHostnameUnavailable Reason = "hostname_unavailable"
	// ReasonSetupFailed means that Laravel Cloud stopped trying to connect the
	// domain, or no longer has it.
	ReasonSetupFailed Reason = "setup_failed"
	// ReasonNotReady means that an active domain is no longer fully
	// verified. It keeps resolving.
	ReasonNotReady Reason = "not_ready"
)

// OperatorError is a problem that only you can fix. Don't show it to customers.
type OperatorError string

// The problems that cloud-domains:status explains.
const (
	OperatorErrorUnauthorized            OperatorError = "unauthorized"
	OperatorErrorEnvironmentUnavailable  OperatorError = "environment_unavailable"
	OperatorErrorEnvironmentMismatch     OperatorError = "environment_mismatch"
	OperatorErrorRequestRejected         OperatorError = "request_rejected"
	OperatorErrorPaginationLimitExceeded OperatorError = "pagination_limit_exceeded"
	OperatorErrorCreateUnconfirmed       OperatorError = "create_unconfirmed"
)

// Owner is a model that owns domains. List every owner in laravel.Options.Morphs.
type Owner interface{ OwnsDomains() }

// Domain is a hostname that belongs to one owner. Its JSON leaves out what
// customers shouldn't see.
type Domain struct {
	model.Model

	ID        uuid.UUID `json:"id"`
	OwnerType string    `json:"owner_type"`
	OwnerID   string    `json:"owner_id"`
	Hostname  string    `json:"hostname"`

	// These are the domain's Options. WWWRedirect is nil for none.
	ZeroDowntime bool         `json:"zero_downtime"`
	Cloudflare   Cloudflare   `json:"cloudflare"`
	WWWRedirect  *WWWRedirect `json:"www_redirect"`
	Wildcard     bool         `json:"wildcard"`

	State  State   `json:"state"`
	Reason *Reason `json:"reason"`

	OperatorError   *OperatorError `json:"-"`
	EnvironmentID   string         `json:"-"`
	CloudID         *string        `json:"-"`
	Attempt         int            `json:"-"`
	CreateSentAt    *time.Time     `json:"-"`
	CreateRefusedAt *time.Time     `json:"-"`

	// The statuses are the ones Laravel Cloud returned. For a domain with
	// several names, each is the first one that isn't verified.
	HostnameStatus *string `json:"hostname_status"`
	SSLStatus      *string `json:"ssl_status"`
	OriginStatus   *string `json:"origin_status"`

	// DNSRecords are the records that Laravel Cloud asks the customer to
	// publish. It's empty until Laravel Cloud has created the domain, and has
	// no origin records while the domain is pre-verifying.
	DNSRecords DNSRecords `json:"dns_records"`

	ActivatedAt *time.Time `json:"activated_at"`
	CheckedAt   *time.Time `json:"checked_at"`
	NextCheckAt *time.Time `json:"next_check_at"`
	CreatedAt   time.Time  `json:"created_at"`
	UpdatedAt   time.Time  `json:"updated_at"`

	Owner Owner `json:"owner,omitzero" model:"morph_to"`
}

// TableName returns the name of the domains table.
func (Domain) TableName() string { return "cloud_domains" }

// IsActive reports whether the domain is ready to serve its owner. A
// pre-verified domain resolves too, but isn't active yet.
func (d *Domain) IsActive() bool { return d.State == StateActive }

func (d *Domain) notReady() bool { return d.Reason != nil && *d.Reason == ReasonNotReady }

func (d *Domain) preVerification() bool {
	return d.State == StatePreVerifying || d.State == StatePreVerified
}

func (d *Domain) pending() bool {
	return d.State == StatePendingDNS || d.State == StatePendingTLS || d.preVerification()
}

// www returns the second name of a domain with a redirect, or an empty string.
func (d *Domain) www() string {
	if d.WWWRedirect == nil {
		return ""
	}

	return "www." + d.Hostname
}

// overlaps reports whether two domains can't exist together. An owner may add a
// hostname below their own wildcard.
func (d *Domain) overlaps(other *Domain) bool {
	if d.www() == other.Hostname || other.www() == d.Hostname {
		return true
	}
	if d.OwnerType == other.OwnerType && d.OwnerID == other.OwnerID {
		return false
	}

	return d.Wildcard && isBelow(other.Hostname, d.Hostname) || other.Wildcard && isBelow(d.Hostname, other.Hostname)
}

// DNSRecord is a record that the customer has to publish.
type DNSRecord struct {
	Type  string `json:"type"`
	Name  string `json:"name"`
	Value string `json:"value"`
	// Purpose is ownership, certificate, or origin.
	Purpose string `json:"purpose"`
}

// DNSRecords is a list of records, stored as JSON.
type DNSRecords []DNSRecord

// Value implements [driver.Valuer].
func (r DNSRecords) Value() (driver.Value, error) {
	if r == nil {
		return nil, nil
	}
	encoded, err := json.Marshal([]DNSRecord(r))

	return string(encoded), err
}

// Scan implements [database/sql.Scanner].
func (r *DNSRecords) Scan(value any) error {
	*r = nil
	switch value := value.(type) {
	case nil:
		return nil
	case []byte:
		return json.Unmarshal(value, (*[]DNSRecord)(r))
	case string:
		return json.Unmarshal([]byte(value), (*[]DNSRecord)(r))
	default:
		return fmt.Errorf("clouddomains: can't read DNS records from %T", value)
	}
}
