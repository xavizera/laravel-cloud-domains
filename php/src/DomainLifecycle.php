<?php

namespace Xavizera\CloudDomains;

use Closure;
use Illuminate\Contracts\Config\Repository;
use Illuminate\Contracts\Events\Dispatcher;
use Illuminate\Database\Eloquent\Builder;
use Illuminate\Support\Carbon;
use Xavizera\CloudDomains\Cloud\Action;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\Cloud\CloudDomain;
use Xavizera\CloudDomains\Cloud\Result;
use Xavizera\CloudDomains\Enums\DomainReason;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Enums\OperatorError;
use Xavizera\CloudDomains\Events\DomainActivated;
use Xavizera\CloudDomains\Events\DomainDeactivated;
use Xavizera\CloudDomains\Events\DomainNeedsAttention;
use Xavizera\CloudDomains\Events\DomainNeedsOperator;
use Xavizera\CloudDomains\Events\DomainPreVerified;
use Xavizera\CloudDomains\Events\DomainRemoved;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;
use Xavizera\CloudDomains\Jobs\PollDomains;
use Xavizera\CloudDomains\Jobs\ProcessDomain;
use Xavizera\CloudDomains\Jobs\RefreshDomain;
use Xavizera\CloudDomains\Jobs\WakeDomains;

/**
 * Moves domains through their lifecycle.
 *
 * Network requests never run inside a transaction. Every write goes through update() or drop(), which lock
 * the row and stop if another worker, or a removal, changed it since it was read.
 *
 * @internal
 */
class DomainLifecycle
{
    private const PENDING_INTERVAL = 5 * 60;

    private const FAST_WINDOW = 15 * 60;

    // This and the next one end 5 minutes early. A check due a full hour after a job ran would miss the hourly sync.
    private const ACTIVE_INTERVAL = (24 * 60 - 5) * 60;

    private const OPERATOR_INTERVAL = 55 * 60;

    private const REFUSED_INTERVAL = 60;

    private const REFUSED_LIMIT = 5 * 60;

    private const IDEMPOTENCY_WINDOW = 24 * 60 * 60;

    public function __construct(
        private readonly CloudClient $cloud,
        private readonly Dispatcher $events,
        private readonly Repository $config,
    ) {}

    /**
     * Queue the checks that are due, and tell whether there were any.
     */
    public function dispatchDue(): bool
    {
        MissingConfiguration::check($this->config);

        $any = false;

        foreach ($this->due(DomainState::processed())->select('id')->lazyById(500, 'id') as $domain) {
            ProcessDomain::dispatch($domain->id);
            $any = true;
        }

        if ($this->due(DomainState::polled())->exists()) {
            PollDomains::dispatch();
            $any = true;
        }

        return $any;
    }

    public function requestCheck(Domain $domain): void
    {
        $domain->refresh();

        if (in_array($domain->state, DomainState::pending(), true)) {
            RefreshDomain::dispatch($domain->id)->afterCommit();

            return;
        }

        $changes = ['next_check_at' => now()];

        if ($domain->state === DomainState::NeedsAttention) {
            $changes += ['state' => DomainState::Provisioning, 'reason' => null];
        }

        if ($this->update($domain, $changes)) {
            $domain->state === DomainState::Active
                ? PollDomains::dispatch()->afterCommit()
                : ProcessDomain::dispatch($domain->id)->afterCommit();
        }
    }

    public function requestRemoval(Domain $domain): void
    {
        $current = $domain->getConnection()->transaction(function () use ($domain) {
            // The lock keeps other workers from changing the state before the write, because removal must win.
            $current = Domain::query()->lockForUpdate()->find($domain->id);

            if ($current !== null) {
                $this->update($current, [
                    'state' => DomainState::Removing,
                    'reason' => null,
                    'next_check_at' => now(),
                ], $current->isActive() ? DomainDeactivated::class : null);
            }

            return $current;
        }, attempts: 3);

        if ($current === null) {
            return;
        }

        $domain->setRawAttributes($current->getAttributes(), true);

        ProcessDomain::dispatch($domain->id)->afterCommit();
    }

    /**
     * Remove the domains that never connected and haven't changed for a number of days. Returns how many.
     */
    public function prune(int $days): int
    {
        $eligible = Domain::query()
            ->where('state', DomainState::NeedsAttention)
            ->whereNull('activated_at')
            ->where('updated_at', '<=', now()->subDays($days));

        $removed = 0;

        foreach ((clone $eligible)->select('id')->lazyById(500, 'id') as $candidate) {
            $removed += $candidate->getConnection()->transaction(function () use ($eligible, $candidate) {
                // The customer may have started the setup again since the domain was selected.
                $domain = (clone $eligible)->lockForUpdate()->find($candidate->id);

                if ($domain === null) {
                    return 0;
                }

                $this->requestRemoval($domain);

                return 1;
            }, attempts: 3);
        }

        return $removed;
    }

    /**
     * Take the next step of a domain that is waiting for this package.
     */
    public function process(Domain $domain): void
    {
        MissingConfiguration::check($this->config);

        match ($domain->state) {
            DomainState::Provisioning => $this->provision($domain),
            DomainState::Removing => $this->cleanUp($domain),
            default => null,
        };
    }

    /**
     * Ask Laravel Cloud to check a domain now, because the customer asked.
     */
    public function refresh(Domain $domain): void
    {
        MissingConfiguration::check($this->config);

        if ($domain->cloud_id === null
            || ! in_array($domain->state, DomainState::pending(), true)
            || $this->environmentChanged($domain)) {
            return;
        }

        $result = $this->cloud->verify($domain->cloud_id);

        if ($result->ok() && $result->domain()) {
            $this->apply($domain, $result->domain());
        } elseif ($result->action === Action::Operator) {
            $this->stop($domain, $result);
        }
    }

    /**
     * Read the status of every domain that is due, with as few requests as possible.
     */
    public function poll(): void
    {
        MissingConfiguration::check($this->config);

        $domains = $this->due(DomainState::polled())
            ->whereNotNull('cloud_id')
            ->get()
            ->reject(fn (Domain $domain) => $this->environmentChanged($domain));

        if ($domains->isEmpty()) {
            return;
        }

        $list = $this->cloud->list($this->environment());

        foreach ($domains as $domain) {
            if (! $list->ok()) {
                $this->postpone($domain, $list);

                continue;
            }

            $found = $list->findById((string) $domain->cloud_id);

            match (true) {
                $found === null => $this->confirmMissing($domain),
                $this->needsDetails($domain) => $this->lookUp($domain),
                default => $this->apply($domain, $found),
            };
        }
    }

    private function provision(Domain $domain): void
    {
        if ($this->environmentChanged($domain)) {
            return;
        }

        // A Cloud domain that is still here failed, and is replaced by a new one.
        if ($domain->cloud_id !== null) {
            if (! $this->deleteFromCloud($domain) || ! $this->update($domain, [
                'cloud_id' => null,
                'attempt' => $domain->attempt + 1,
                'create_sent_at' => null,
                'dns_records' => null,
                'hostname_status' => null,
                'ssl_status' => null,
                'origin_status' => null,
            ])) {
                return;
            }
        } elseif ($this->createIsTooOldToRepeat($domain)) {
            if (! $this->nothingWasCreated($domain)
                || ! $this->update($domain, ['attempt' => $domain->attempt + 1, 'create_sent_at' => null])) {
                return;
            }
        }

        $result = $this->create($domain);

        if ($result === null) {
            return;
        }

        if ($result->ok() && $result->domain()) {
            $state = $domain->zero_downtime ? DomainState::PreVerifying : DomainState::PendingDns;

            $created = $this->update($domain, [
                'state' => $state,
                'cloud_id' => $result->domain()->id,
                'dns_records' => $this->recordsFor($state, $result->domain()->records($domain->options()) ?? []),
                'create_refused_at' => null,
                'operator_error' => null,
                'next_check_at' => now(),
            ]);

            if ($created) {
                PollDomains::dispatch()->afterCommit();
            }
        } elseif ($result->action === Action::RetryLimited) {
            $this->hostnameRefused($domain);
        } else {
            $this->postpone($domain, $result);
        }
    }

    private function hostnameRefused(Domain $domain): void
    {
        $since = $domain->create_refused_at ?? now();

        if ($since->copy()->addSeconds(self::REFUSED_LIMIT)->isFuture()) {
            $this->update($domain, [
                'create_refused_at' => $since,
                'operator_error' => null,
                'next_check_at' => $this->after(self::REFUSED_INTERVAL),
            ]);

            return;
        }

        $this->update($domain, [
            'state' => DomainState::NeedsAttention,
            'reason' => DomainReason::HostnameUnavailable,
            'create_refused_at' => null,
            'operator_error' => null,
            'next_check_at' => null,
        ], DomainNeedsAttention::class);
    }

    private function cleanUp(Domain $domain): void
    {
        if ($domain->cloud_id === null && $domain->create_sent_at === null) {
            $this->drop($domain);

            return;
        }

        if ($this->environmentChanged($domain)) {
            return;
        }

        if ($domain->cloud_id === null) {
            if ($this->createIsTooOldToRepeat($domain)) {
                if ($this->nothingWasCreated($domain)) {
                    $this->drop($domain);
                }

                return;
            }

            // Repeating the create with the same key tells us which domain it made, if any.
            $result = $this->create($domain);

            if ($result === null) {
                return;
            }

            if ($result->action === Action::RetryLimited) {
                $this->drop($domain);

                return;
            }

            if (! $result->ok() || ! $result->domain()) {
                $this->postpone($domain, $result);

                return;
            }

            if (! $this->update($domain, ['cloud_id' => $result->domain()->id])) {
                return;
            }
        }

        if ($this->deleteFromCloud($domain)) {
            $this->drop($domain);
        }
    }

    /**
     * Send the create request of the domain's current attempt. Returns null if the domain changed meanwhile.
     */
    private function create(Domain $domain): ?Result
    {
        $sentBefore = $domain->create_sent_at;

        // Record the request before sending it, so a crash can't hide a domain that it created.
        if ($sentBefore === null && ! $this->update($domain, ['create_sent_at' => now()])) {
            return null;
        }

        $result = $this->cloud->create(
            $domain->environment_id,
            $domain->hostname,
            $domain->options(),
            $domain->id.'-'.$domain->attempt,
        );

        if ($result->action === Action::Find) {
            $list = $this->cloud->list($domain->environment_id);
            $found = $list->ok() ? $list->findByName($domain->hostname) : null;

            return match (true) {
                $found !== null => new Result(Action::Ok, [$found]),
                $list->ok() => new Result(Action::Retry),
                default => $list,
            };
        }

        // Laravel Cloud answered that it created nothing.
        $rejected = match ($result->action) {
            Action::Operator => $this->update($domain, ['create_sent_at' => $sentBefore]),
            Action::RetryLimited => $this->update($domain, ['create_sent_at' => null]),
            default => true,
        };

        return $rejected ? $result : null;
    }

    private function createIsTooOldToRepeat(Domain $domain): bool
    {
        return $domain->create_sent_at !== null
            && ! $domain->create_sent_at->copy()->addSeconds(self::IDEMPOTENCY_WINDOW)->isFuture();
    }

    /**
     * Determine that an old create request with an unknown result made nothing.
     */
    private function nothingWasCreated(Domain $domain): bool
    {
        $list = $this->cloud->list($domain->environment_id);

        if (! $list->ok()) {
            $this->postpone($domain, $list);

            return false;
        }

        if ($list->findByName($domain->hostname) === null) {
            return true;
        }

        $this->update($domain, [
            'operator_error' => OperatorError::CreateUnconfirmed,
            'next_check_at' => $this->after(self::OPERATOR_INTERVAL),
        ]);

        return false;
    }

    /**
     * Delete the domain that this claim created, and confirm that it is gone.
     */
    private function deleteFromCloud(Domain $domain): bool
    {
        $result = $this->cloud->delete((string) $domain->cloud_id);

        if ($result->action === Action::ConfirmMissing) {
            $list = $this->cloud->list($domain->environment_id);

            $result = $list->ok() && $list->findById((string) $domain->cloud_id) !== null
                ? new Result(Action::Retry)
                : $list;
        }

        if ($result->ok()) {
            return true;
        }

        $this->postpone($domain, $result);

        return false;
    }

    /**
     * Determine if the list says too little about a domain. It has only the statuses of the hostname itself.
     */
    private function needsDetails(Domain $domain): bool
    {
        return $domain->state === DomainState::PreVerifying || $domain->www_redirect !== null || $domain->wildcard;
    }

    /**
     * Get a domain that the list has. If it isn't found now, the two disagree and nothing is confirmed.
     */
    private function lookUp(Domain $domain): void
    {
        $result = $this->cloud->get((string) $domain->cloud_id);

        $result->ok() && $result->domain()
            ? $this->apply($domain, $result->domain())
            : $this->postpone($domain, $result);
    }

    /**
     * Get a domain that is missing from the list, because pages can shift between requests.
     */
    private function confirmMissing(Domain $domain): void
    {
        $result = $this->cloud->get((string) $domain->cloud_id);

        if ($result->ok() && $result->domain()) {
            $this->apply($domain, $result->domain());
        } elseif ($result->action === Action::ConfirmMissing) {
            $this->markAsGone($domain);
        } else {
            $this->postpone($domain, $result);
        }
    }

    /**
     * Record that Laravel Cloud confirmed that a domain is gone, so it has no statuses.
     */
    private function markAsGone(Domain $domain): void
    {
        $this->update($domain, [
            'state' => DomainState::NeedsAttention,
            'reason' => DomainReason::SetupFailed,
            'hostname_status' => null,
            'ssl_status' => null,
            'origin_status' => null,
            'operator_error' => null,
            'checked_at' => now(),
            'next_check_at' => null,
        ], $domain->isActive() ? [DomainDeactivated::class, DomainNeedsAttention::class] : DomainNeedsAttention::class);
    }

    /**
     * Record what Laravel Cloud says about a domain.
     */
    private function apply(Domain $domain, CloudDomain $cloud): void
    {
        [$hostname, $ssl, $origin] = $cloud->statuses($domain->options());
        [$state, $reason] = CloudDomain::stateFor($hostname, $ssl, $origin);

        // Until a zero downtime domain is connected or fails, only its pre-verification matters.
        if (in_array($domain->state, [DomainState::PreVerifying, DomainState::PreVerified], true)
            && ! in_array($state, [DomainState::Active, DomainState::NeedsAttention], true)) {
            $state = $cloud->stage === 'origin' && $ssl === 'verified' ? DomainState::PreVerified : $domain->state;
        }

        $changes = [
            'hostname_status' => $hostname,
            'ssl_status' => $ssl,
            'origin_status' => $origin,
            'operator_error' => null,
            'checked_at' => now(),
        ];

        $records = $cloud->records($domain->options());

        if ($records !== null) {
            // A domain that fails before it's verified isn't ready for the switch either.
            $failedEarly = $domain->state === DomainState::PreVerifying && $state === DomainState::NeedsAttention;

            $changes['dns_records'] = $this->recordsFor($failedEarly ? $domain->state : $state, $records);
        }

        // Losing readiness doesn't change who holds the hostname, so an active domain keeps resolving.
        if ($domain->isActive()) {
            $ready = $state === DomainState::Active;

            $this->update($domain, $changes + [
                'reason' => $ready ? null : DomainReason::NotReady,
                'next_check_at' => $this->after(self::ACTIVE_INTERVAL),
            ], $ready ? null : DomainNeedsAttention::class);

            return;
        }

        $this->update($domain, $changes + ['state' => $state, 'reason' => $reason] + match ($state) {
            DomainState::Active => ['activated_at' => now(), 'next_check_at' => $this->after(self::ACTIVE_INTERVAL)],
            DomainState::NeedsAttention => ['next_check_at' => null],
            default => ['next_check_at' => $this->nextPendingCheck($domain)],
        }, match ($state) {
            DomainState::Active => DomainActivated::class,
            DomainState::NeedsAttention => DomainNeedsAttention::class,
            DomainState::PreVerified => $domain->state === $state ? null : DomainPreVerified::class,
            default => null,
        });
    }

    /**
     * Leave out the origin records until a zero downtime domain is ready, so that nobody switches too early.
     *
     * @param  list<DnsRecord>  $records
     * @return list<DnsRecord>
     */
    private function recordsFor(DomainState $state, array $records): array
    {
        return $state === DomainState::PreVerifying
            ? array_values(array_filter($records, fn (DnsRecord $record) => $record->purpose !== 'origin'))
            : $records;
    }

    /**
     * Check a new setup every minute, because most customers publish their records right away.
     */
    private function nextPendingCheck(Domain $domain): Carbon
    {
        $new = $domain->create_sent_at?->copy()->addSeconds(self::FAST_WINDOW)->isFuture() ?? false;

        // Wakes run at the start of a minute, so a full minute from now would miss the next one.
        return $new ? Carbon::now()->addMinute()->startOfMinute() : $this->after(self::PENDING_INTERVAL);
    }

    private function postpone(Domain $domain, Result $result): void
    {
        if ($result->action === Action::Operator) {
            $this->stop($domain, $result);

            return;
        }

        $this->update($domain, ['next_check_at' => $this->after(max(self::PENDING_INTERVAL, $result->retryAfter ?? 0))]);
    }

    private function stop(Domain $domain, Result $result): void
    {
        $this->update($domain, [
            'operator_error' => $result->error,
            'next_check_at' => $this->after(self::OPERATOR_INTERVAL),
        ]);
    }

    private function environmentChanged(Domain $domain): bool
    {
        if ($domain->environment_id === $this->environment()) {
            return false;
        }

        $this->update($domain, [
            'operator_error' => OperatorError::EnvironmentMismatch,
            'next_check_at' => $this->after(self::OPERATOR_INTERVAL),
        ]);

        return true;
    }

    private function environment(): string
    {
        return (string) $this->config->get('cloud-domains.environment');
    }

    /**
     * @param  list<DomainState>  $states
     * @return Builder<Domain>
     */
    private function due(array $states): Builder
    {
        return Domain::query()->whereIn('state', $states)->where('next_check_at', '<=', now());
    }

    private function after(int $seconds): Carbon
    {
        return Carbon::now()->addSeconds($seconds);
    }

    /**
     * Change a domain, unless it changed since it was read.
     *
     * @param  array<string, mixed>  $changes
     * @param  class-string|list<class-string>|null  $events
     */
    private function update(Domain $domain, array $changes, string|array|null $events = null): bool
    {
        return $this->locked($domain, function (Domain $current) use ($domain, $changes, $events) {
            $wasNotReady = $current->reason === DomainReason::NotReady;
            $operatorError = $current->operator_error;

            $current->fill($changes)->save();

            $domain->setRawAttributes($current->getAttributes(), true);

            // This loss of readiness was already reported.
            $events = $wasNotReady && $current->reason === DomainReason::NotReady ? [] : (array) $events;

            if ($current->operator_error !== null && $current->operator_error !== $operatorError) {
                $events[] = DomainNeedsOperator::class;
            }

            foreach ($events as $event) {
                $this->events->dispatch(new $event($current));
            }

            if (isset($changes['next_check_at'])) {
                WakeDomains::arm($changes['next_check_at']);
            }
        });
    }

    /**
     * Forget a domain, unless it changed since it was read.
     */
    private function drop(Domain $domain): bool
    {
        return $this->locked($domain, function (Domain $current) {
            $current->delete();

            $this->events->dispatch(new DomainRemoved($current->id, $current->hostname, $current->owner_type, $current->owner_id));
        });
    }

    /**
     * @param  Closure(Domain): void  $callback
     */
    private function locked(Domain $domain, Closure $callback): bool
    {
        return $domain->getConnection()->transaction(function () use ($domain, $callback) {
            $current = Domain::query()->lockForUpdate()->find($domain->id);

            if ($current === null || $current->state !== $domain->state || $current->attempt !== $domain->attempt) {
                return false;
            }

            $callback($current);

            return true;
        }, attempts: 3);
    }
}
