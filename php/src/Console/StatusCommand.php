<?php

namespace Xavizera\CloudDomains\Console;

use Illuminate\Console\Command;
use Symfony\Component\Console\Attribute\AsCommand;
use Xavizera\CloudDomains\Cloud\Action;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\Domain;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Enums\OperatorError;

#[AsCommand(name: 'cloud-domains:status')]
final class StatusCommand extends Command
{
    protected $signature = 'cloud-domains:status';

    protected $description = 'Show the state of your custom domains, and the problems that you need to fix';

    public function handle(CloudClient $cloud): int
    {
        $hasToken = filled(config('cloud-domains.token'));
        $environment = config('cloud-domains.environment');
        $result = $hasToken && filled($environment) ? $cloud->list($environment) : null;

        $this->components->twoColumnDetail('API token', $hasToken ? 'Set' : '<fg=red>Missing</>');
        $this->components->twoColumnDetail('Environment', filled($environment) ? $environment : '<fg=red>Missing</>');
        $this->components->twoColumnDetail('Laravel Cloud', match ($result?->action) {
            null => '<fg=red>Not checked</>',
            Action::Ok => 'Connected',
            Action::Operator => $this->explain($result->error),
            default => 'No answer. Try again later.',
        });

        $counts = Domain::query()->toBase()->selectRaw('state, count(*) as total')->groupBy('state')->pluck('total', 'state');

        foreach (DomainState::cases() as $state) {
            $this->components->twoColumnDetail(str($state->value)->replace('_', ' ')->ucfirst(), (string) ($counts[$state->value] ?? 0));
        }

        $problems = Domain::query()->whereNotNull('operator_error');
        $total = $problems->count();

        if ($total === 0) {
            return $result === null || $result->action === Action::Operator ? self::FAILURE : self::SUCCESS;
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
            OperatorError::EnvironmentMismatch => 'This domain belongs to another environment than the one your application uses.',
            OperatorError::RequestRejected => 'Laravel Cloud rejected the request. Update this package, or report the problem.',
            OperatorError::PaginationLimitExceeded => 'The domain list exceeds 100 pages. Check the number of domains in this environment or report the problem.',
            OperatorError::CreateUnconfirmed => 'Laravel Cloud has this domain, but it may not be ours. If nothing else uses it, delete it there.',
            null => '',
        };
    }
}
