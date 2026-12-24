use std::any::type_name;
use std::marker::PhantomData;

use laravel::axum::extract::FromRequestParts;
use laravel::axum::http::request::Parts;
use laravel::http::{Middleware, Next, Request, Response};

use crate::{Domain, HasCustomDomains, resolve};

/// Middleware that finds the domain that serves the request's host, and its owner of type `T`. Read
/// them with [`CustomDomain`]. It never blocks a request by itself.
pub struct ResolveCustomDomain<T>(PhantomData<fn() -> T>);

impl<T: HasCustomDomains> ResolveCustomDomain<T> {
    /// Creates the middleware, for example `ResolveCustomDomain::<Team>::new()`.
    #[must_use]
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<T: HasCustomDomains> Default for ResolveCustomDomain<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: HasCustomDomains> Middleware for ResolveCustomDomain<T> {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let found = resolve::<T>(&request.host()).await?;
        request.extensions_mut().insert(CustomDomain(found));

        Ok(next.run(request).await)
    }
}

/// What [`ResolveCustomDomain`] found: the domain and its owner, or `None` if the request's host
/// isn't a customer's domain. Take it as an argument in a handler or middleware.
///
/// It fails with a `500` if the middleware with the same `T` didn't run.
#[derive(Clone, Debug)]
pub struct CustomDomain<T>(pub Option<(Domain, T)>);

impl<T: HasCustomDomains, S: Send + Sync> FromRequestParts<S> for CustomDomain<T> {
    type Rejection = laravel::Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> laravel::Result<Self> {
        parts.extensions.get::<Self>().cloned().ok_or_else(|| {
            let owner = type_name::<T>();

            laravel::Error::msg(format!(
                "add the middleware `ResolveCustomDomain::<{owner}>::new()` to this route to use `CustomDomain<{owner}>`"
            ))
        })
    }
}
