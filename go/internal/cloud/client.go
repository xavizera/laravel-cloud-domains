package cloud

import (
	"context"
	"net/http"
	"net/url"
	"strconv"
	"time"

	"go.laravel.com/httpclient"
)

const (
	baseURL  = "https://cloud.laravel.com/api"
	maxPages = 100
)

// Client sends requests to Laravel Cloud.
type Client struct {
	http *httpclient.Client
}

// NewClient returns a client that authenticates with token.
func NewClient(token string) *Client {
	return &Client{http: httpclient.BaseURL(baseURL).
		Token(token).
		AcceptJSON().
		ConnectTimeout(5 * time.Second).
		Timeout(20 * time.Second).
		CheckRedirect(func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse })}
}

type createRequest struct {
	Name               string  `json:"name"`
	WWWRedirect        *string `json:"www_redirect"`
	WildcardEnabled    bool    `json:"wildcard_enabled"`
	AllowDowntime      bool    `json:"allow_downtime"`
	CloudflareStrategy string  `json:"cloudflare_strategy"`
	VerificationMethod string  `json:"verification_method"`
}

// Create implements [API].
func (c *Client) Create(ctx context.Context, environment string, domain NewDomain, idempotencyKey string) Result {
	body := createRequest{
		Name:               domain.Hostname,
		WWWRedirect:        domain.WWWRedirect,
		WildcardEnabled:    domain.Wildcard,
		AllowDowntime:      true,
		CloudflareStrategy: domain.Cloudflare,
		VerificationMethod: "real_time",
	}
	if domain.ZeroDowntime {
		body.AllowDowntime = false
		body.VerificationMethod = "pre_verification"
	}
	if domain.Cloudflare == "proxy" {
		body.CloudflareStrategy = "dns_proxy"
	}
	client := c.http.Header("Idempotency-Key", idempotencyKey).JSON(body)

	return one(send(ctx, client, "create", http.MethodPost, environmentPath(environment)))
}

// List implements [API].
func (c *Client) List(ctx context.Context, environment string) Result {
	domains := []Domain{}

	for page := 1; page <= maxPages; page++ {
		result, body := send(ctx, c.http.QueryParam("page", strconv.Itoa(page)), "list", http.MethodGet, environmentPath(environment))
		if result.Action != OK {
			return result
		}

		resources, ok := body["data"].([]any)
		if !ok {
			return Result{Action: Retry}
		}
		for _, resource := range resources {
			domain, ok := ParseDomain(resource)
			if !ok {
				return Result{Action: Retry}
			}
			domains = append(domains, domain)
		}

		links, _ := body["links"].(map[string]any)
		if text(links["next"]) == "" {
			return Result{Action: OK, Domains: domains}
		}
	}

	// An incomplete list could make a domain look deleted.
	return Result{Action: PaginationLimit}
}

// Get implements [API].
func (c *Client) Get(ctx context.Context, id string) Result {
	return one(send(ctx, c.http, "get", http.MethodGet, domainPath(id)))
}

// Verify implements [API].
func (c *Client) Verify(ctx context.Context, id string) Result {
	return one(send(ctx, c.http, "verify", http.MethodPost, domainPath(id)+"/verify"))
}

// Delete implements [API].
func (c *Client) Delete(ctx context.Context, id string) Result {
	result, _ := send(ctx, c.http, "delete", http.MethodDelete, domainPath(id))

	return result
}

// ActionFor decides what to do with a failed request. A status of 0 means that
// no response arrived.
func ActionFor(operation string, status int, code string, nameRejected bool) Action {
	switch {
	case status == http.StatusUnauthorized, status == http.StatusForbidden:
		return Operator
	case operation == "verify":
		return Ignore
	case status == 0, status == http.StatusTooManyRequests, status >= 500:
		return Retry
	case status == http.StatusNotFound && (operation == "get" || operation == "delete"):
		return ConfirmMissing
	case status == http.StatusConflict && code == "idempotency_key_response_unavailable":
		return Find
	case status == http.StatusConflict:
		return Retry
	case status == http.StatusUnprocessableEntity && operation == "create" && nameRejected && code == "":
		return RetryLimited
	default:
		return Operator
	}
}

// send returns the decoded body of a successful response too.
func send(ctx context.Context, client *httpclient.Client, operation, method, path string) (Result, map[string]any) {
	res, err := client.Send(ctx, method, path)
	if err != nil {
		return Result{Action: ActionFor(operation, 0, "", false)}, nil
	}

	// A body that isn't a JSON object leaves body nil.
	body, _ := res.JSON[map[string]any]()

	if res.Successful() {
		return Result{Action: OK, Status: res.Status}, body
	}

	fields, _ := body["errors"].(map[string]any)
	retryAfter, _ := res.RetryAfter(ctx)

	return Result{
		Action:     ActionFor(operation, res.Status, text(body["code"]), filled(fields["name"])),
		Status:     res.Status,
		RetryAfter: retryAfter,
	}, nil
}

// one reads the domain of a response. Without a readable body we can't know
// what happened, so we ask again.
func one(result Result, body map[string]any) Result {
	if result.Action != OK {
		return result
	}

	domain, ok := ParseDomain(body["data"])
	if !ok {
		return Result{Action: Retry}
	}
	result.Domains = []Domain{domain}

	return result
}

func filled(value any) bool {
	switch value := value.(type) {
	case string:
		return value != ""
	case []any:
		return len(value) > 0
	default:
		return false
	}
}

func environmentPath(id string) string { return "/environments/" + url.PathEscape(id) + "/domains" }

func domainPath(id string) string { return "/domains/" + url.PathEscape(id) }
