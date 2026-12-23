<?php

namespace Xavizera\CloudDomains;

use Illuminate\Contracts\Config\Repository;
use Illuminate\Database\Eloquent\Builder;
use Illuminate\Database\Eloquent\Model;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Exceptions\HostnameUnavailable;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;
use Xavizera\CloudDomains\Jobs\ProcessDomain;
use Xavizera\CloudDomains\Jobs\WakeDomains;

class DomainManager
{
    private const CLOUD_HOSTS = '*.laravel.cloud';

    public function __construct(private readonly Repository $config) {}

    /**
     * Add a hostname for an owner, or return it unchanged if the owner already has it. The first owner to add it holds it.
     *
     * @throws InvalidHostname
     * @throws HostnameUnavailable
     */
    public function add(Model $owner, string $hostname, ?DomainOptions $options = null): Domain
    {
        $options ??= new DomainOptions;
        $hostname = Hostname::parse($hostname, $this->reserved(), $options);

        MissingConfiguration::check($this->config);

        $now = now();

        $domain = (new Domain)->getConnection()->transaction(function () use ($owner, $hostname, $options, $now) {
            $this->takeTurn();

            $domain = Domain::query()->lockForUpdate()->firstWhere('hostname', $hostname);

            if ($domain !== null) {
                return $domain;
            }

            if ($this->overlaps($owner, $hostname, $options)) {
                throw new HostnameUnavailable;
            }

            return Domain::query()->createOrFirst(['hostname' => $hostname], [
                'owner_type' => $owner->getMorphClass(),
                'owner_id' => $owner->getKey(),
                'zero_downtime' => $options->zeroDowntime,
                'cloudflare' => $options->cloudflare,
                'www_redirect' => $options->wwwRedirect,
                'wildcard' => $options->wildcard,
                'state' => DomainState::Provisioning,
                'environment_id' => $this->config->get('cloud-domains.environment'),
                'attempt' => 1,
                'next_check_at' => $now,
            ]);
        }, attempts: 3);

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
     * Find the domain that serves a request's host. This reads only the database.
     */
    public function resolve(string $hostname): ?Domain
    {
        try {
            // The other reserved hostnames still need the query, because one may have connected before it was reserved.
            $hostname = Hostname::parse($hostname, [self::CLOUD_HOSTS]);
        } catch (InvalidHostname) {
            return null;
        }

        [$label, $parent] = explode('.', $hostname, 2);

        $domains = Domain::query()
            ->with('owner')
            ->whereIn('hostname', [$hostname, $parent])
            ->whereIn('state', DomainState::resolved())
            ->get();

        // Don't fall back to the parent if the owner of an exact match is gone, because it may belong to somebody else.
        $domain = $domains->firstWhere('hostname', $hostname)
            ?? $domains->first(fn (Domain $domain) => $domain->wildcard || ($label === 'www' && $domain->www_redirect !== null));

        return $domain?->owner === null ? null : $domain;
    }

    /**
     * Make other adds wait until this transaction ends, because a unique index can't see domains that overlap.
     */
    private function takeTurn(): void
    {
        // An upsert locks the row whether it exists or not. Inserting it if it's missing can deadlock.
        (new Domain)->getConnection()->table('cloud_domain_locks')->upsert([['name' => 'add']], ['name'], ['name']);
    }

    /**
     * Determine if another domain covers one of the names that this one would cover.
     */
    private function overlaps(Model $owner, string $hostname, DomainOptions $options): bool
    {
        // A locking read sees what others committed, even if the caller's transaction started before that.
        $exists = fn (Builder $query): bool => $query->lockForUpdate()->first() !== null;

        // Laravel Cloud can't connect one name twice, not even for the same owner.
        if ($options->wwwRedirect !== null && $exists(Domain::query()->where('hostname', 'www.'.$hostname))) {
            return true;
        }

        if (str_starts_with($hostname, 'www.')
            && $exists(Domain::query()->where('hostname', substr($hostname, 4))->whereNotNull('www_redirect'))) {
            return true;
        }

        $strangers = fn (): Builder => Domain::query()->whereNot(fn (Builder $query) => $query
            ->where('owner_type', $owner->getMorphClass())
            ->where('owner_id', $owner->getKey()));

        $labels = explode('.', $hostname);
        $parents = [];

        for ($i = 1; $i < count($labels) - 1; $i++) {
            $parents[] = implode('.', array_slice($labels, $i));
        }

        return ($parents !== [] && $exists($strangers()->whereIn('hostname', $parents)->where('wildcard', true)))
            || ($options->wildcard && $exists($strangers()->whereLike('hostname', '%.'.$hostname)));
    }

    /**
     * @return list<string>
     */
    private function reserved(): array
    {
        $app = parse_url((string) $this->config->get('app.url'), PHP_URL_HOST);

        return array_values(array_filter([
            self::CLOUD_HOSTS,
            is_string($app) ? $app : null,
            ...$this->config->array('cloud-domains.reserved'),
        ]));
    }
}
