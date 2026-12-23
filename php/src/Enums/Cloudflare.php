<?php

namespace Xavizera\CloudDomains\Enums;

/**
 * How a customer's domain uses Cloudflare.
 */
enum Cloudflare: string
{
    case None = 'none';

    /** Cloudflare hosts the DNS. */
    case Dns = 'dns';

    /** Cloudflare hosts the DNS and proxies the hostname. */
    case Proxy = 'proxy';
}
