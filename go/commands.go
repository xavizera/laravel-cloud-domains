package clouddomains

import (
	"context"
	"fmt"
	"strconv"
	"strings"

	"go.laravel.com/console"
	"go.laravel.com/model"
)

type syncCommand struct{ domains *CloudDomains }

func (*syncCommand) Name() string        { return "cloud-domains:sync" }
func (*syncCommand) Description() string { return "Queue the custom domain checks that are due" }

func (s *syncCommand) Run(ctx context.Context, _ *console.Console) error {
	return s.domains.sync(ctx)
}

type statusCommand struct{ domains *CloudDomains }

func (*statusCommand) Name() string { return "cloud-domains:status" }
func (*statusCommand) Description() string {
	return "Show the state of your custom domains, and the problems that you need to fix"
}

func (s *statusCommand) Run(ctx context.Context, c *console.Console) error {
	missing := c.Paint(console.Error, "Missing")
	token, environment := "Set", s.domains.config.Environment
	if s.domains.config.Token == "" {
		token = missing
	}
	if environment == "" {
		environment = missing
	}

	rows := [][]string{{"API token", token}, {"Environment", environment}}
	for _, state := range states {
		count, err := model.Query[Domain]().WhereEq("state", state).Count(ctx)
		if err != nil {
			return err
		}
		name := strings.ReplaceAll(string(state), "_", " ")
		rows = append(rows, []string{strings.ToUpper(name[:1]) + name[1:], strconv.Itoa(count)})
	}
	c.Table([]string{"Custom domains", ""}, rows)

	problems := model.Query[Domain]().WhereNotNull("operator_error")
	total, err := problems.Count(ctx)
	if err != nil {
		return err
	}
	if total == 0 {
		return s.domains.configured()
	}
	domains, err := problems.Oldest().Limit(50).Get(ctx)
	if err != nil {
		return err
	}

	rows = nil
	for _, domain := range domains {
		rows = append(rows, []string{domain.Hostname, explain(*domain.OperatorError)})
	}
	c.Table([]string{"Domain", "Problem"}, rows)

	noun := "domains"
	if total == 1 {
		noun = "domain"
	}

	return fmt.Errorf("%d %s can't continue until you fix a problem", total, noun)
}

func explain(problem OperatorError) string {
	switch problem {
	case OperatorErrorUnauthorized:
		return "Laravel Cloud refused the request. Check the token's expiry and permissions, and your organization's billing."
	case OperatorErrorEnvironmentUnavailable:
		return "The token can't reach the environment."
	case OperatorErrorEnvironmentMismatch:
		return "This domain belongs to another environment than LARAVEL_CLOUD_ENVIRONMENT_ID."
	case OperatorErrorRequestRejected:
		return "Laravel Cloud rejected the request. Update this package, or report the problem."
	case OperatorErrorPaginationLimitExceeded:
		return "The domain list exceeds 100 pages. Check the number of domains in this environment or report the problem."
	case OperatorErrorCreateUnconfirmed:
		return "Laravel Cloud has this domain, but it may not be ours. If nothing else uses it, delete it there."
	default:
		return string(problem)
	}
}
