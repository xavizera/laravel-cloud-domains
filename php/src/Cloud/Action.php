<?php

namespace Xavizera\CloudDomains\Cloud;

/**
 * What to do with the result of a Laravel Cloud request.
 *
 * @internal
 */
enum Action: string
{
    case Ok = 'ok';
    case Retry = 'retry';
    case RetryLimited = 'retry_limited';
    case Find = 'find';
    case ConfirmMissing = 'confirm_missing';
    case Operator = 'operator';
    case Ignore = 'ignore';
}
