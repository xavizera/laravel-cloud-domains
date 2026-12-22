<?php

namespace Xavizera\CloudDomains\Enums;

/**
 * A problem that only the application's operator can fix. Never show it to customers.
 */
enum OperatorError: string
{
    case Unauthorized = 'unauthorized';
    case EnvironmentUnavailable = 'environment_unavailable';
    case EnvironmentMismatch = 'environment_mismatch';
    case RequestRejected = 'request_rejected';
    case PaginationLimitExceeded = 'pagination_limit_exceeded';
    case CreateUnconfirmed = 'create_unconfirmed';
}
