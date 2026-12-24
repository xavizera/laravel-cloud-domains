<?php

namespace Xavizera\CloudDomains\Testing;

use Illuminate\Http\Client\Factory;
use Xavizera\CloudDomains\Cloud\Action;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\Cloud\CloudDomain;
use Xavizera\CloudDomains\Cloud\CloudName;
use Xavizera\CloudDomains\Cloud\Result;
use Xavizera\CloudDomains\DnsRecord;
use Xavizera\CloudDomains\DomainOptions;
use Xavizera\CloudDomains\Enums\Cloudflare;

/**
 * Laravel Cloud, in memory.
 *
 * @internal
 */
final class FakeCloudClient extends CloudClient
{
    /** @var array<string, CloudDomain> */
    public array $domains = [];

    /** @var array<string, string> */
    private array $keys = [];

    private int $created = 0;

    public function __construct()
    {
        parent::__construct(new Factory, 'fake');
    }

    public function create(string $environment, string $hostname, DomainOptions $options, string $idempotencyKey): Result
    {
        if (! isset($this->keys[$idempotencyKey])) {
            $id = 'fake-'.(++$this->created);

            $this->keys[$idempotencyKey] = $id;
            $this->put($id, $hostname, $options, $options->zeroDowntime ? 'pre_verification' : 'origin', ['pending', 'pending', 'pending']);
        }

        return new Result(Action::Ok, [$this->domains[$this->keys[$idempotencyKey]]]);
    }

    public function list(string $environment): Result
    {
        return new Result(Action::Ok, array_values($this->domains));
    }

    public function get(string $id): Result
    {
        return isset($this->domains[$id])
            ? new Result(Action::Ok, [$this->domains[$id]])
            : new Result(Action::ConfirmMissing);
    }

    public function verify(string $id): Result
    {
        return $this->get($id);
    }

    public function delete(string $id): Result
    {
        unset($this->domains[$id]);

        return new Result(Action::Ok);
    }

    /**
     * Every name that the domain covers gets the same statuses.
     *
     * @param  array{string, string, string}  $statuses  Those of the hostname, the certificate and the origin.
     */
    public function put(string $id, string $hostname, DomainOptions $options, string $stage, array $statuses): void
    {
        $covered = fn (string $name): CloudName => new CloudName($statuses, self::records($name, $options));

        $this->domains[$id] = new CloudDomain(
            $id,
            $hostname,
            $covered($hostname),
            $options->wwwRedirect !== null ? $covered('www.'.$hostname) : null,
            $options->wildcard ? $covered('*.'.$hostname) : null,
            $stage,
        );
    }

    /**
     * @return list<DnsRecord>
     */
    private static function records(string $name, DomainOptions $options): array
    {
        // A wildcard shares these records with its hostname.
        $base = str_starts_with($name, '*.') ? substr($name, 2) : $name;
        $isProxied = $options->cloudflare === Cloudflare::Proxy;
        $records = [];

        if ($options->zeroDowntime && ! $isProxied) {
            $records[] = new DnsRecord('TXT', '_cf-custom-hostname.'.$base, 'fake-token', 'ownership');
        }

        if ($options->zeroDowntime || $options->wildcard || $isProxied) {
            $records[] = new DnsRecord('CNAME', '_acme-challenge.'.$base, $base.'.dcv.example.net', 'certificate');
        }

        $records[] = $options->cloudflare === Cloudflare::None
            ? new DnsRecord('A', $name, '203.0.113.10', 'origin')
            : new DnsRecord('CNAME', $name, 'target.example.net', 'origin');

        return $records;
    }
}
