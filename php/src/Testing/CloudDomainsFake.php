<?php

namespace Xavizera\CloudDomains\Testing;

use Illuminate\Contracts\Foundation\Application;
use InvalidArgumentException;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\DomainLifecycle;
use Xavizera\CloudDomains\Enums\DomainState;

/**
 * Moves domains through their real lifecycle, against a fake Laravel Cloud.
 */
final class CloudDomainsFake
{
    private function __construct(
        private readonly Application $app,
        private readonly FakeCloudClient $cloud,
    ) {}

    /**
     * @internal
     */
    public static function install(Application $app): self
    {
        $fake = new self($app, new FakeCloudClient);

        $app->instance(CloudClient::class, $fake->cloud);

        $config = $app->make('config');
        $config->set('cloud-domains.token', 'fake');
        if (blank($config->get('cloud-domains.environment'))) {
            $config->set('cloud-domains.environment', 'fake');
        }

        return $fake;
    }

    /**
     * Create the domain on the fake Laravel Cloud, without running the queue.
     */
    public function provision(Domain $domain): Domain
    {
        $domain->refresh();

        if ($domain->state === DomainState::Provisioning) {
            $this->lifecycle()->process($domain);
        }

        return $domain->refresh();
    }

    /**
     * Verify a zero downtime domain before its customer switches their DNS, creating it first if needed.
     */
    public function preVerify(Domain $domain): Domain
    {
        if (! $domain->zero_downtime) {
            throw new InvalidArgumentException("Only a zero downtime domain can be pre-verified, and {$domain->hostname} isn't one.");
        }

        return $this->report($domain, ['verified', 'verified', 'pending']);
    }

    /**
     * Connect the domain, creating it first if needed.
     */
    public function activate(Domain $domain): Domain
    {
        return $this->report($domain, ['verified', 'verified', 'verified']);
    }

    /**
     * Make Laravel Cloud give up on the domain.
     */
    public function fail(Domain $domain): Domain
    {
        return $this->report($domain, ['failed', 'failed', 'failed']);
    }

    /**
     * Finish the removal of a domain without running the queue.
     */
    public function finishRemoval(Domain $domain): void
    {
        $domain = Domain::query()->find($domain->id);

        if ($domain?->state === DomainState::Removing) {
            $this->lifecycle()->process($domain);
        }
    }

    /**
     * @param  array{string, string, string}  $statuses  Those of the hostname, the certificate and the origin.
     */
    private function report(Domain $domain, array $statuses): Domain
    {
        $this->provision($domain);

        if ($domain->cloud_id !== null) {
            $this->cloud->put($domain->cloud_id, $domain->hostname, $domain->options(), 'origin', $statuses);

            Domain::query()->whereKey($domain->id)->whereNotNull('next_check_at')->update(['next_check_at' => now()]);

            $this->lifecycle()->poll();
        }

        return $domain->refresh();
    }

    private function lifecycle(): DomainLifecycle
    {
        return $this->app->make(DomainLifecycle::class);
    }
}
