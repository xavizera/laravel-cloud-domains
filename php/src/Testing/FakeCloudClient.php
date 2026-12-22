<?php

namespace Xavizera\CloudDomains\Testing;

use Illuminate\Http\Client\Factory;
use Xavizera\CloudDomains\Cloud\Action;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\Cloud\CloudDomain;
use Xavizera\CloudDomains\Cloud\Result;
use Xavizera\CloudDomains\DnsRecord;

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

    public function create(string $environment, string $hostname, string $idempotencyKey): Result
    {
        if (! isset($this->keys[$idempotencyKey])) {
            $id = 'fake-'.(++$this->created);

            $this->keys[$idempotencyKey] = $id;
            $this->put($id, $hostname, 'pending');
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

    public function put(string $id, string $hostname, string $status): void
    {
        $this->domains[$id] = new CloudDomain($id, $hostname, $status, $status, $status, [
            new DnsRecord('A', $hostname, '203.0.113.10', 'origin'),
        ]);
    }
}
