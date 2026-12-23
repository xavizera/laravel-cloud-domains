<?php

namespace Xavizera\CloudDomains\Console;

use Illuminate\Console\Command;
use Symfony\Component\Console\Attribute\AsCommand;
use Xavizera\CloudDomains\DomainLifecycle;

#[AsCommand(name: 'cloud-domains:prune')]
final class PruneCommand extends Command
{
    protected $signature = 'cloud-domains:prune {--days=7 : Days without a change before a domain is removed}';

    protected $description = 'Remove the custom domains whose setup failed and that never connected';

    public function handle(DomainLifecycle $lifecycle): int
    {
        $days = filter_var($this->option('days'), FILTER_VALIDATE_INT, ['options' => ['min_range' => 1, 'max_range' => 3650]]);

        if ($days === false) {
            $this->components->error('--days must be a whole number from 1 to 3650.');

            return self::FAILURE;
        }

        $removed = $lifecycle->prune($days);

        $this->components->info("Removed {$removed} ".str('domain')->plural($removed).'.');

        return self::SUCCESS;
    }
}
