<?php

namespace Xavizera\CloudDomains\Cloud;

use Xavizera\CloudDomains\DnsRecord;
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
     * @param  list<DnsRecord>|null  $dnsRecords  Null when the response had no records, as in lists.
     */
    public function __construct(
        public string $id,
        public string $name,
        public ?string $hostnameStatus,
        public ?string $sslStatus,
        public ?string $originStatus,
        public ?array $dnsRecords = null,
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

        return new self(
            $id,
            $string('name') ?? '',
            $string('hostname_status'),
            $string('ssl_status'),
            $string('origin_status'),
            is_array($attributes['dns_records'] ?? null) ? self::records($attributes['dns_records']) : null,
        );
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
     * @param  array<mixed>  $records
     * @return list<DnsRecord>
     */
    public static function records(array $records): array
    {
        $certificates = is_array($records['ssl'] ?? null) ? array_values($records['ssl']) : [];

        $candidates = [
            [$records['pre_verification'] ?? null, 'ownership'],
            ...array_map(fn ($record) => [$record, 'certificate'], [...$certificates, $records['dcv'] ?? null]),
            [$records['origin'] ?? $records['origin_cname'] ?? null, 'origin'],
        ];

        $normalized = [];

        foreach ($candidates as [$record, $purpose]) {
            if (is_array($record)
                && is_string($record['type'] ?? null)
                && is_string($record['name'] ?? null) && $record['name'] !== ''
                && is_string($record['value'] ?? null) && $record['value'] !== '') {
                $normalized[] = new DnsRecord($record['type'], $record['name'], $record['value'], $purpose);
            }
        }

        return $normalized;
    }
}
