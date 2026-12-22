<?php

namespace Xavizera\CloudDomains\Enums;

/**
 * Why a domain needs the customer's attention.
 */
enum DomainReason: string
{
    /** Laravel Cloud refused the hostname, usually because it's connected elsewhere. */
    case HostnameUnavailable = 'hostname_unavailable';

    /** Laravel Cloud stopped trying to connect the domain, or no longer has it. */
    case SetupFailed = 'setup_failed';

    /** An active domain is no longer fully verified. It keeps resolving. */
    case NotReady = 'not_ready';
}
