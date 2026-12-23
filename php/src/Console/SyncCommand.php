<?php

namespace Xavizera\CloudDomains\Console;

use Illuminate\Console\Command;
use Symfony\Component\Console\Attribute\AsCommand;
use Xavizera\CloudDomains\DomainLifecycle;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;

#[AsCommand(name: 'cloud-domains:sync')]
final class SyncCommand extends Command
{
    protected $signature = 'cloud-domains:sync';

    protected $description = 'Queue the custom domain checks that are due';

    public function handle(DomainLifecycle $lifecycle): int
    {
        try {
            $lifecycle->dispatchDue();
        } catch (MissingConfiguration $e) {
            $this->components->error($e->getMessage());

            return self::FAILURE;
        }

        return self::SUCCESS;
    }
}
