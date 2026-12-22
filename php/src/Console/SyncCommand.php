<?php

namespace Xavizera\CloudDomains\Console;

use Illuminate\Console\Command;
use Symfony\Component\Console\Attribute\AsCommand;
use Xavizera\CloudDomains\DomainLifecycle;

#[AsCommand(name: 'cloud-domains:sync')]
final class SyncCommand extends Command
{
    protected $signature = 'cloud-domains:sync';

    protected $description = 'Queue the custom domain checks that are due';

    public function handle(DomainLifecycle $lifecycle): int
    {
        if (blank(config('cloud-domains.token')) || blank(config('cloud-domains.environment'))) {
            $this->components->error('Set LARAVEL_CLOUD_API_TOKEN and LARAVEL_CLOUD_ENVIRONMENT_ID.');

            return self::FAILURE;
        }

        $lifecycle->dispatchDue();

        return self::SUCCESS;
    }
}
