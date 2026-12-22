<?php

namespace Xavizera\CloudDomains;

use Illuminate\Contracts\Config\Repository;
use Illuminate\Database\Eloquent\Model;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;
use Xavizera\CloudDomains\Jobs\ProcessDomain;

class DomainManager
{
    public function __construct(private readonly Repository $config) {}

    /**
     * Add a hostname for an owner, or return it if the owner already has it. The first owner to add it holds it.
     *
     * @throws InvalidHostname
     * @throws HostnameUnavailable
     */
    public function add(Model $owner, string $hostname): Domain
    {
        $hostname = Hostname::parse($hostname, $this->reserved());
        $environment = $this->config->get('cloud-domains.environment');

        if (blank($environment)) {
            throw MissingConfiguration::environment();
        }

        if (blank($this->config->get('cloud-domains.token'))) {
            throw MissingConfiguration::token();
        }

        $domain = Domain::query()->createOrFirst(['hostname' => $hostname], [
            'owner_type' => $owner->getMorphClass(),
            'owner_id' => $owner->getKey(),
            'state' => DomainState::Provisioning,
            'environment_id' => $environment,
            'attempt' => 1,
            'next_check_at' => now(),
        ]);

        if ($domain->wasRecentlyCreated) {
            ProcessDomain::dispatch($domain->id)->afterCommit();

            return $domain;
        }

        $owned = $domain->owner_type === $owner->getMorphClass() && (string) $domain->owner_id === (string) $owner->getKey();

        if (! $owned || $domain->state === DomainState::Removing) {
            throw new HostnameUnavailable;
        }

        return $domain;
    }

    /**
     * Find the active domain for a request's host. This reads only the database.
     */
    public function resolve(string $hostname): ?Domain
    {
        $hostname = Hostname::normalize($hostname);

        if ($hostname === null) {
            return null;
        }

        $domain = Domain::query()
            ->with('owner')
            ->where('hostname', $hostname)
            ->where('state', DomainState::Active)
            ->first();

        return $domain?->owner === null ? null : $domain;
    }

    /**
     * @return list<string>
     */
    private function reserved(): array
    {
        $app = parse_url((string) $this->config->get('app.url'), PHP_URL_HOST);

        return array_values(array_filter([
            '*.laravel.cloud',
            is_string($app) ? $app : null,
            ...$this->config->array('cloud-domains.reserved'),
        ]));
    }
}
