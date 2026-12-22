<?php

namespace Xavizera\CloudDomains\Enums;

/**
 * Why a domain needs the customer's attention.
 */
enum DomainReason: string
{
    /** Laravel Cloud refused the hostname, usually because it's connected elsewhere. */
    case HostnameUnavailable = 'hostname_unavailable';

    /** Laravel Cloud stopped trying to connect the domain. */
    case SetupFailed = 'setup_failed';

    /** An active domain is no longer fully verified, or is missing from Laravel Cloud. */
    case NotReady = 'not_ready';
}
