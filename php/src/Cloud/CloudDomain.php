<?php

namespace Xavizera\CloudDomains\Cloud;

use Xavizera\CloudDomains\DnsRecord;
use Xavizera\CloudDomains\DomainOptions;
use Xavizera\CloudDomains\Enums\DomainReason;
use Xavizera\CloudDomains\Enums\DomainState;

/**
 * A domain as Laravel Cloud describes it.
 *
 * @internal
 */
final readonly class CloudDomain
{
    /**
     * @param  CloudName  $root  The hostname itself.
     * @param  CloudName|null  $www  Null in lists, as are the wildcard and the stage.
     */
    public function __construct(
        public string $id,
        public string $name,
        public CloudName $root,
        public ?CloudName $www = null,
        public ?CloudName $wildcard = null,
        public ?string $stage = null,
    ) {}

    /**
     * @param  array<mixed>  $resource
     */
    public static function fromResource(array $resource): ?self
    {
        $id = $resource['id'] ?? null;
        $attributes = $resource['attributes'] ?? null;

        if (! is_string($id) || $id === '' || ! is_array($attributes)) {
            return null;
        }

        $string = fn (string $key): ?string => is_string($attributes[$key] ?? null) ? $attributes[$key] : null;
        $name = fn (string $key): ?CloudName => is_array($attributes[$key] ?? null) ? CloudName::fromAttributes($attributes[$key]) : null;

        return new self(
            $id,
            $string('name') ?? '',
            CloudName::fromAttributes($attributes),
            $name('www'),
            $name('wildcard'),
            $string('stage'),
        );
    }

    /**
     * Combine the statuses of every name that the options ask for: hostname, certificate and origin.
     *
     * @return array{string|null, string|null, string|null}
     */
    public function statuses(DomainOptions $options): array
    {
        $names = $this->names($options);

        $combine = function (int $index) use ($names): ?string {
            $statuses = array_map(fn (?CloudName $name) => $name?->statuses[$index], $names);

            foreach ([fn ($status) => in_array($status, ['failed', 'disabled'], true), fn ($status) => $status !== 'verified'] as $isWorse) {
                foreach ($statuses as $status) {
                    if ($isWorse($status)) {
                        return $status;
                    }
                }
            }

            return 'verified';
        };

        return [$combine(0), $combine(1), $combine(2)];
    }

    /**
     * List the records of every name that the options ask for, each only once. Null if the response had none, as in lists.
     *
     * @return list<DnsRecord>|null
     */
    public function records(DomainOptions $options): ?array
    {
        if ($this->root->records === null) {
            return null;
        }

        $records = [];

        foreach ($this->names($options) as $name) {
            foreach ($name->records ?? [] as $record) {
                $records[serialize([$record->type, $record->name, $record->value])] ??= $record;
            }
        }

        return array_values($records);
    }

    /**
     * Decide the state that a set of provider statuses leads to. Values we don't know never activate a domain.
     *
     * @return array{DomainState, DomainReason|null}
     */
    public static function stateFor(?string $hostname, ?string $ssl, ?string $origin): array
    {
        $statuses = [$hostname, $ssl, $origin];

        return match (true) {
            $statuses === ['verified', 'verified', 'verified'] => [DomainState::Active, null],
            in_array('failed', $statuses, true), in_array('disabled', $statuses, true) => [DomainState::NeedsAttention, DomainReason::SetupFailed],
            $hostname === 'verified' && $origin === 'verified' => [DomainState::PendingTls, null],
            default => [DomainState::PendingDns, null],
        };
    }

    /**
     * The names that the options ask for. One that the response lacks is null.
     *
     * @return list<CloudName|null>
     */
    private function names(DomainOptions $options): array
    {
        return [
            $this->root,
            ...($options->wwwRedirect !== null ? [$this->www] : []),
            ...($options->wildcard ? [$this->wildcard] : []),
        ];
    }
}
