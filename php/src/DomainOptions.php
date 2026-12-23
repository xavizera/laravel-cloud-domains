<?php

namespace Xavizera\CloudDomains;

use Xavizera\CloudDomains\Enums\Cloudflare;
use Xavizera\CloudDomains\Enums\WwwRedirect;

/**
 * How to connect a domain. To change these later, remove the domain and add it again.
 */
final readonly class DomainOptions
{
    /**
     * @param  bool  $zeroDowntime  Verify the domain before the customer switches their DNS.
     * @param  WwwRedirect|null  $wwwRedirect  Also connect the "www." name, and redirect between the two.
     * @param  bool  $wildcard  Also connect every subdomain.
     */
    public function __construct(
        public bool $zeroDowntime = false,
        public Cloudflare $cloudflare = Cloudflare::None,
        public ?WwwRedirect $wwwRedirect = null,
        public bool $wildcard = false,
    ) {}
}
