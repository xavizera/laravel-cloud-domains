package clouddomains

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"strconv"
	"strings"

	"go.laravel.com/console"
	"go.laravel.com/model"

	"github.com/xavizera/laravel-cloud-domains/go/internal/cloud"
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

	notConfigured := s.domains.configured()
	connection, refused := c.Paint(console.Error, "Not checked"), false
	if notConfigured == nil {
		connection, refused = s.connection(ctx)
	}

	rows := [][]string{{"API token", token}, {"Environment", environment}, {"Laravel Cloud", connection}}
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
	if total == 0 && refused {
		// The table already explains the problem.
		return console.Exit(1)
	}
	if total == 0 {
		return notConfigured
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

// connection asks Laravel Cloud for the environment's domains. It returns what
// to show, and whether you have to fix a problem.
func (s *statusCommand) connection(ctx context.Context) (string, bool) {
	result := s.domains.cloud.List(ctx, s.domains.config.Environment)
	switch result.Action {
	case cloud.OK:
		return "Connected", false
	case cloud.Operator, cloud.PaginationLimit:
		return explain(operatorError(result)), true
	default:
		return "No answer. Try again later.", false
	}
}

func explain(problem OperatorError) string {
	switch problem {
	case OperatorErrorUnauthorized:
		return "Laravel Cloud refused the request. Check the token's expiry and permissions, and your organization's billing."
	case OperatorErrorEnvironmentUnavailable:
		return "The token can't reach the environment."
	case OperatorErrorEnvironmentMismatch:
		return "This domain belongs to another environment than the one your application uses."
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

type pruneCommand struct {
	domains *CloudDomains
	days    int
}

func (*pruneCommand) Name() string { return "cloud-domains:prune" }
func (*pruneCommand) Description() string {
	return "Remove the custom domains whose setup failed and that never connected"
}

func (p *pruneCommand) Flags(flags *flag.FlagSet) {
	flags.IntVar(&p.days, "days", 7, "How many `days` without a change before a domain is removed")
}

func (p *pruneCommand) Run(ctx context.Context, c *console.Console) error {
	if p.days < 1 || p.days > 3650 {
		return errors.New("--days must be a whole number from 1 to 3650.")
	}

	removed, err := p.domains.prune(ctx, p.days)
	if err != nil {
		return err
	}

	noun := "domains"
	if removed == 1 {
		noun = "domain"
	}
	c.Successf("Removed %d %s.", removed, noun)

	return nil
}
