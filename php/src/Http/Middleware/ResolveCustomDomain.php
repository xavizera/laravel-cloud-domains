<?php

namespace Xavizera\CloudDomains\Http\Middleware;

use Closure;
use Illuminate\Http\Request;
use Symfony\Component\HttpFoundation\Response;
use Xavizera\CloudDomains\DomainManager;

/**
 * Puts the active domain for the request's host in the "customDomain" request attribute, or null if there is none.
 */
final class ResolveCustomDomain
{
    public function __construct(private readonly DomainManager $domains) {}

    /**
     * @param  Closure(Request): Response  $next
     */
    public function handle(Request $request, Closure $next): Response
    {
        $request->attributes->set('customDomain', $this->domains->resolve($request->getHost()));

        return $next($request);
    }
}
