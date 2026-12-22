use laravel::config::Section;
use laravel::console::{Console, command};
use laravel::container::Inject;

use crate::lifecycle::CloudDomains;
use crate::{CloudDomainsConfig, Domain, OperatorError, State};

/// Queue the custom domain checks that are due.
#[command("cloud-domains:sync")]
async fn sync(domains: Inject<CloudDomains>) -> laravel::Result<()> {
    domains.sync().await
}

/// Show the state of your custom domains, and the problems that you need to fix.
#[command("cloud-domains:status")]
async fn status(config: Section<CloudDomainsConfig>, console: &mut Console) -> laravel::Result<u8> {
    let missing_token = config.token.trim().is_empty();
    let missing_environment = config.environment.trim().is_empty();
    let mut rows = vec![
        [
            "API token".to_owned(),
            if missing_token { "Missing" } else { "Set" }.to_owned(),
        ],
        [
            "Environment".to_owned(),
            if missing_environment {
                "Missing"
            } else {
                &config.environment
            }
            .to_owned(),
        ],
    ];
    for state in State::ALL {
        let count = Domain::query().filter(Domain::state.eq(state)).count().await?;
        rows.push([name(state).to_owned(), count.to_string()]);
    }
    console.table(["Custom domains", ""], rows);

    let problems = Domain::query().filter(Domain::operator_error.is_not_null());
    let total = problems.count().await?;
    if total == 0 {
        return Ok(u8::from(missing_token || missing_environment));
    }

    let domains = problems.order_by(Domain::created_at.asc()).limit(50).get().await?;
    console.table(
        ["Domain", "Problem"],
        domains
            .iter()
            .map(|domain| [domain.hostname.as_str(), domain.operator_error.map_or("", explain)]),
    );
    let noun = if total == 1 { "domain" } else { "domains" };
    console.error(format!("{total} {noun} can't continue until you fix a problem"));

    Ok(1)
}

const fn name(state: State) -> &'static str {
    match state {
        State::Provisioning => "Provisioning",
        State::PendingDns => "Pending dns",
        State::PendingTls => "Pending tls",
        State::Active => "Active",
        State::NeedsAttention => "Needs attention",
        State::Removing => "Removing",
    }
}

const fn explain(problem: OperatorError) -> &'static str {
    match problem {
        OperatorError::Unauthorized => {
            "Laravel Cloud refused the request. Check the token's expiry and permissions, and your organization's billing."
        }
        OperatorError::EnvironmentUnavailable => "The token can't reach the environment.",
        OperatorError::EnvironmentMismatch => {
            "This domain belongs to another environment than LARAVEL_CLOUD_ENVIRONMENT_ID."
        }
        OperatorError::RequestRejected => {
            "Laravel Cloud rejected the request. Update this package, or report the problem."
        }
        OperatorError::PaginationLimitExceeded => {
            "The domain list exceeds 100 pages. Check the number of domains in this environment or report the problem."
        }
        OperatorError::CreateUnconfirmed => {
            "Laravel Cloud has this domain, but it may not be ours. If nothing else uses it, delete it there."
        }
    }
}
