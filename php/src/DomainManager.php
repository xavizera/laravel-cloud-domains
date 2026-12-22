<?php

namespace Xavizera\CloudDomains;

use Illuminate\Contracts\Config\Repository;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Support\Str;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;

class DomainManager
{
    public function __construct(private readonly Repository $config) {}

    /**
     * Claim a hostname for an owner, or return the claim that the owner already has.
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

        $key = [
            'owner_type' => $owner->getMorphClass(),
            'owner_id' => $owner->getKey(),
            'hostname' => $hostname,
        ];

        $holder = Domain::query()->where('proven_hostname', $hostname)->first();

        if ($holder && ($holder->owner_type !== $key['owner_type'] || (string) $holder->owner_id !== (string) $key['owner_id'])) {
            throw new HostnameUnavailable;
        }

        // An expired claim must not hand its old token to a new one.
        Domain::query()->where($key)
            ->where('state', DomainState::AwaitingOwnership)
            ->where('expires_at', '<=', now())
            ->delete();

        $domain = Domain::query()->createOrFirst($key, [
            'token' => 'cloud-domains-'.Str::random(40),
            'state' => DomainState::AwaitingOwnership,
            'environment_id' => $environment,
            'attempt' => 1,
            'next_check_at' => now(),
            'expires_at' => now()->addHours($this->config->integer('cloud-domains.expires_after')),
        ]);

        if ($domain->state === DomainState::Removing) {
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
            ->where('proven_hostname', $hostname)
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
