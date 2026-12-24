use std::time::Duration;

use laravel::http::client::{Client as Http, PendingRequest, Response, reqwest};
use laravel::time::ToSpan;
use laravel::time::fmt::rfc2822;
use serde_json::{Value, json};

use super::{Action, CloudDomain, Outcome};
use crate::{Cloudflare, DomainOptions};

const BASE_URL: &str = "https://cloud.laravel.com/api";
const MAX_PAGES: u32 = 100;

/// Sends requests to Laravel Cloud.
pub(crate) struct Client {
    pub(crate) http: Http,
    token: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Create,
    List,
    Get,
    Verify,
    Delete,
}

impl Client {
    pub(crate) fn new(token: &str) -> Self {
        Self {
            http: Http::new()
                .connect_timeout(5.seconds())
                .timeout(20.seconds())
                .configure_transport(|transport| transport.redirect(reqwest::redirect::Policy::none())),
            token: token.to_owned(),
        }
    }

    pub(crate) async fn create(
        &self,
        environment: &str,
        hostname: &str,
        options: DomainOptions,
        idempotency_key: &str,
    ) -> Outcome {
        let request = self
            .api()
            .url_parameters([("environment", environment)])
            .header("Idempotency-Key", idempotency_key)
            .json(json!({
                "name": hostname,
                "www_redirect": options.www_redirect,
                "wildcard_enabled": options.wildcard,
                "allow_downtime": !options.zero_downtime,
                "cloudflare_strategy": match options.cloudflare {
                    Cloudflare::None => "none",
                    Cloudflare::Dns => "dns",
                    Cloudflare::Proxy => "dns_proxy",
                },
                "verification_method": if options.zero_downtime { "pre_verification" } else { "real_time" },
            }))
            .post("/environments/{environment}/domains");

        one(send(Operation::Create, request).await)
    }

    pub(crate) async fn list(&self, environment: &str) -> Outcome {
        let mut domains = Vec::new();

        for page in 1..=MAX_PAGES {
            let request = self
                .api()
                .url_parameters([("environment", environment)])
                .query([("page", page)])
                .get("/environments/{environment}/domains");
            let (outcome, body) = send(Operation::List, request).await;
            if outcome.action != Action::Ok {
                return outcome;
            }

            let parsed: Option<Vec<_>> = body["data"]
                .as_array()
                .and_then(|resources| resources.iter().map(CloudDomain::parse).collect());
            let Some(parsed) = parsed else {
                return Outcome::new(Action::Retry);
            };
            domains.extend(parsed);

            if body["links"]["next"].as_str().unwrap_or_default().is_empty() {
                return Outcome::found(domains);
            }
        }

        // An incomplete list could make a domain look deleted.
        Outcome::new(Action::PaginationLimit)
    }

    pub(crate) async fn get(&self, id: &str) -> Outcome {
        one(send(Operation::Get, self.domain(id).get("/domains/{id}")).await)
    }

    pub(crate) async fn verify(&self, id: &str) -> Outcome {
        one(send(Operation::Verify, self.domain(id).post("/domains/{id}/verify")).await)
    }

    pub(crate) async fn delete(&self, id: &str) -> Outcome {
        send(Operation::Delete, self.domain(id).delete("/domains/{id}")).await.0
    }

    fn api(&self) -> PendingRequest {
        self.http.base_url(BASE_URL).token(&self.token).accept_json()
    }

    fn domain(&self, id: &str) -> PendingRequest {
        self.api().url_parameters([("id", id)])
    }
}

/// Decides what to do with a failed request. No status means that no response arrived.
pub(crate) fn action_for(operation: Operation, status: Option<u16>, code: &str, name_rejected: bool) -> Action {
    match (operation, status) {
        (_, Some(401 | 403)) => Action::Operator,
        (Operation::Verify, _) => Action::Ignore,
        (_, None | Some(429 | 500..)) => Action::Retry,
        (Operation::Get | Operation::Delete, Some(404)) => Action::ConfirmMissing,
        (_, Some(409)) if code == "idempotency_key_response_unavailable" => Action::Find,
        (_, Some(409)) => Action::Retry,
        (Operation::Create, Some(422)) if name_rejected && code.is_empty() => Action::RetryLimited,
        _ => Action::Operator,
    }
}

/// Returns the decoded body of a successful response too. It's null if it isn't JSON.
async fn send(operation: Operation, request: PendingRequest) -> (Outcome, Value) {
    let Ok(response) = request.await else {
        return (Outcome::new(action_for(operation, None, "", false)), Value::Null);
    };
    let status = Some(response.status().as_u16());
    let body: Value = response.json().unwrap_or_default();

    if response.successful() {
        let outcome = Outcome {
            status,
            ..Outcome::new(Action::Ok)
        };

        return (outcome, body);
    }

    let name_rejected = match &body["errors"]["name"] {
        Value::String(message) => !message.is_empty(),
        Value::Array(messages) => !messages.is_empty(),
        _ => false,
    };
    let code = body["code"].as_str().unwrap_or_default();
    let outcome = Outcome {
        status,
        retry_after: retry_after(&response),
        ..Outcome::new(action_for(operation, status, code, name_rejected))
    };

    (outcome, Value::Null)
}

/// Reads the domain of a response. Without a readable body we can't know what happened, so we ask
/// again.
fn one((outcome, body): (Outcome, Value)) -> Outcome {
    if outcome.action != Action::Ok {
        return outcome;
    }

    CloudDomain::parse(&body["data"]).map_or_else(
        || Outcome::new(Action::Retry),
        |domain| Outcome {
            domains: vec![domain],
            ..outcome
        },
    )
}

/// Reads a number of seconds or an HTTP date.
fn retry_after(response: &Response) -> Option<Duration> {
    let value = response.header("retry-after")?.trim();
    if let Ok(seconds) = value.parse::<u32>() {
        return Some(Duration::from_secs(seconds.into()));
    }
    let date = rfc2822::DateTimeParser::new().parse_timestamp(value).ok()?;

    date.duration_since(laravel::now().timestamp()).try_into().ok()
}
