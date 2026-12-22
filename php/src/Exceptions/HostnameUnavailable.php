<?php

namespace Xavizera\CloudDomains\Exceptions;

use RuntimeException;

final class HostnameUnavailable extends RuntimeException implements CloudDomainsException
{
    public function __construct()
    {
        parent::__construct('This domain name is not available.');
    }
}
