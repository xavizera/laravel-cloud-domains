<?php

namespace Xavizera\CloudDomains\Testing;

use Illuminate\Contracts\Foundation\Application;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\Dns\DnsResolver;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\DomainLifecycle;
use Xavizera\CloudDomains\Enums\DomainState;

/**
 * Moves domains through their real lifecycle, against fake DNS and a fake Laravel Cloud.
 */
final class CloudDomainsFake
{
    private function __construct(
        private readonly Application $app,
        private readonly FakeDnsResolver $dns,
        private readonly FakeCloudClient $cloud,
    ) {}

    /**
     * @internal
     */
    public static function install(Application $app): self
    {
        $fake = new self($app, new FakeDnsResolver, new FakeCloudClient);

        $app->instance(DnsResolver::class, $fake->dns);
        $app->instance(CloudClient::class, $fake->cloud);

        $config = $app->make('config');
        $config->set('cloud-domains.token', 'fake');
        $config->set('cloud-domains.environment', $config->get('cloud-domains.environment') ?? 'fake');

        return $fake;
    }

    /**
     * Publish the customer's TXT record, and check it.
     */
    public function verifyOwnership(Domain $domain): Domain
    {
        $this->dns->records[$domain->challengeName()][] = $domain->token;

        $domain->refresh();

        if (in_array($domain->state, [DomainState::AwaitingOwnership, DomainState::Provisioning], true)) {
            $this->lifecycle()->process($domain);
        }

        return $domain->refresh();
    }

    /**
     * Connect the domain, proving its ownership first if needed.
     */
    public function activate(Domain $domain): Domain
    {
        return $this->report($domain, 'verified');
    }

    /**
     * Make Laravel Cloud give up on the domain.
     */
    public function fail(Domain $domain): Domain
    {
        return $this->report($domain, 'failed');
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

    private function report(Domain $domain, string $status): Domain
    {
        $this->verifyOwnership($domain);

        if ($domain->cloud_id !== null) {
            $this->cloud->put($domain->cloud_id, $domain->hostname, $status);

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
