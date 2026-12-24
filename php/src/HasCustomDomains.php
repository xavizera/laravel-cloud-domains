<?php

namespace Xavizera\CloudDomains;

use Illuminate\Database\Eloquent\Collection;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Database\Eloquent\Relations\MorphMany;

/**
 * Add this to the model that owns domains, such as a team.
 *
 * @property-read Collection<int, Domain> $customDomains
 *
 * @phpstan-require-extends Model
 */
trait HasCustomDomains
{
    /**
     * @return MorphMany<Domain, $this>
     */
    public function customDomains(): MorphMany
    {
        return $this->morphMany(Domain::class, 'owner');
    }

    /**
     * Add a hostname for this model. Authorize the user before you call this.
     *
     * @throws Exceptions\InvalidHostname
     * @throws Exceptions\HostnameUnavailable
     */
    public function addCustomDomain(string $hostname, ?DomainOptions $options = null): Domain
    {
        return app(DomainManager::class)->add($this, $hostname, $options);
    }
}
