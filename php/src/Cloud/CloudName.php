<?php

namespace Xavizera\CloudDomains\Cloud;

use Xavizera\CloudDomains\DnsRecord;

/**
 * What Laravel Cloud says about one of the names that a domain covers.
 *
 * @internal
 */
final readonly class CloudName
{
    /**
     * @param  array{string|null, string|null, string|null}  $statuses  Those of the hostname, the certificate and the origin.
     * @param  list<DnsRecord>|null  $records  Null when the response had no records, as in lists.
     */
    public function __construct(public array $statuses, public ?array $records = null) {}

    /**
     * @param  array<mixed>  $attributes
     */
    public static function fromAttributes(array $attributes): self
    {
        $string = fn (string $key): ?string => is_string($attributes[$key] ?? null) ? $attributes[$key] : null;

        return new self(
            [$string('hostname_status'), $string('ssl_status'), $string('origin_status')],
            is_array($attributes['dns_records'] ?? null) ? self::records($attributes['dns_records']) : null,
        );
    }

    /**
     * List the records to show to the customer, in a stable order.
     *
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
