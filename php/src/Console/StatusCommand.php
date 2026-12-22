<?php

namespace Xavizera\CloudDomains\Console;

use Illuminate\Console\Command;
use Symfony\Component\Console\Attribute\AsCommand;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Enums\OperatorError;

#[AsCommand(name: 'cloud-domains:status')]
final class StatusCommand extends Command
{
    protected $signature = 'cloud-domains:status';

    protected $description = 'Show the state of your custom domains, and the problems that you need to fix';

    public function handle(): int
    {
        $hasToken = filled(config('cloud-domains.token'));
        $environment = config('cloud-domains.environment');
        $this->components->twoColumnDetail('API token', $hasToken ? 'Set' : '<fg=red>Missing</>');
        $this->components->twoColumnDetail('Environment', filled($environment) ? $environment : '<fg=red>Missing</>');

        $counts = Domain::query()->toBase()->selectRaw('state, count(*) as total')->groupBy('state')->pluck('total', 'state');

        foreach (DomainState::cases() as $state) {
            $this->components->twoColumnDetail(str($state->value)->replace('_', ' ')->ucfirst(), (string) ($counts[$state->value] ?? 0));
        }

        $problems = Domain::query()->whereNotNull('operator_error');
        $total = $problems->count();

        if ($total === 0) {
            return $hasToken && filled($environment) ? self::SUCCESS : self::FAILURE;
        }

        $this->newLine();
        $this->components->error("{$total} ".str('domain')->plural($total).' can\'t continue until you fix a problem.');

        foreach ($problems->oldest()->limit(50)->get() as $domain) {
            $this->components->twoColumnDetail($domain->hostname, $this->explain($domain->operator_error));
        }

        return self::FAILURE;
    }

    private function explain(?OperatorError $error): string
    {
        return match ($error) {
            OperatorError::Unauthorized => 'Laravel Cloud refused the request. Check the token\'s expiry and permissions, and your organization\'s billing.',
            OperatorError::EnvironmentUnavailable => 'The token can\'t reach the environment.',
            OperatorError::EnvironmentMismatch => 'This domain belongs to another environment than LARAVEL_CLOUD_ENVIRONMENT_ID.',
            OperatorError::RequestRejected => 'Laravel Cloud rejected the request. Update this package, or report the problem.',
            OperatorError::PaginationLimitExceeded => 'The domain list exceeds 100 pages. Check the number of domains in this environment or report the problem.',
            OperatorError::CreateUnconfirmed => 'Laravel Cloud has this domain, but it may not be ours. If nothing else uses it, delete it there.',
            null => '',
        };
    }
}
