<?php

namespace Xavizera\CloudDomains;

use Illuminate\Contracts\Config\Repository;
use Illuminate\Database\Eloquent\Model;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;
use Xavizera\CloudDomains\Jobs\ProcessDomain;
use Xavizera\CloudDomains\Jobs\WakeDomains;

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
        $hostname = Hostname::parse($hostname, array_values(array_filter([
            ...$this->ownHosts(),
            ...$this->config->array('cloud-domains.reserved'),
        ])));

        MissingConfiguration::check($this->config);

        $now = now();

        $domain = Domain::query()->createOrFirst(['hostname' => $hostname], [
            'owner_type' => $owner->getMorphClass(),
            'owner_id' => $owner->getKey(),
            'state' => DomainState::Provisioning,
            'environment_id' => $this->config->get('cloud-domains.environment'),
            'attempt' => 1,
            'next_check_at' => $now,
        ]);

        if ($domain->wasRecentlyCreated) {
            ProcessDomain::dispatch($domain->id)->afterCommit();
            WakeDomains::arm($now);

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
        try {
            // Reserved hostnames still need the query, because one may have connected before it was reserved.
            $hostname = Hostname::parse($hostname, $this->ownHosts());
        } catch (InvalidHostname) {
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
     * The application's own hosts, which can never be a customer's domain.
     *
     * @return list<string>
     */
    private function ownHosts(): array
    {
        $app = parse_url((string) $this->config->get('app.url'), PHP_URL_HOST);

        return is_string($app) ? ['*.laravel.cloud', $app] : ['*.laravel.cloud'];
    }
}
