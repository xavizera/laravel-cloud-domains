<?php

namespace Xavizera\CloudDomains\Tests;

use PHPUnit\Framework\Attributes\Test;
use Xavizera\CloudDomains\Cloud\CloudClient;
use Xavizera\CloudDomains\Cloud\CloudDomain;
use Xavizera\CloudDomains\Cloud\CloudName;
use Xavizera\CloudDomains\DnsRecord;
use Xavizera\CloudDomains\Exceptions\InvalidHostname;
use Xavizera\CloudDomains\Hostname;

final class FixturesTest extends TestCase
{
    #[Test]
    public function hostnames(): void
    {
        $fixture = self::fixture('hostnames.json');

        foreach ($fixture['cases'] as $case) {
            try {
                $actual = ['normalized' => Hostname::parse($case['input'], $fixture['reserved'])];
            } catch (InvalidHostname $e) {
                $actual = ['error' => $e->reason];
            }

            $this->assertSame(array_diff_key($case, ['input' => 1]), $actual, 'Input: '.json_encode($case['input']));
        }
    }

    #[Test]
    public function refused_options(): void
    {
        $fixture = self::fixture('options.json')['refused'];

        foreach ($fixture['cases'] as $case) {
            $error = null;

            try {
                Hostname::parse($case['hostname'], $fixture['reserved'], self::domainOptions($case['options']));
            } catch (InvalidHostname $e) {
                $error = $e->reason;
            }

            $this->assertSame($case['error'], $error, (string) json_encode($case));
        }
    }

    #[Test]
    public function statuses(): void
    {
        foreach (self::fixture('statuses.json')['cases'] as $case) {
            [$state, $reason] = CloudDomain::stateFor($case['hostname_status'], $case['ssl_status'], $case['origin_status']);

            $this->assertSame([$case['state'], $case['reason']], [$state->value, $reason?->value], (string) json_encode($case));
        }
    }

    #[Test]
    public function dns_records(): void
    {
        foreach (self::fixture('dns-records.json')['cases'] as $case) {
            $records = array_map(fn (DnsRecord $record) => $record->toArray(), CloudName::records($case['input']));

            $this->assertEquals($case['output'], $records, $case['name']);
        }
    }

    #[Test]
    public function errors(): void
    {
        foreach (self::fixture('errors.json')['cases'] as $case) {
            $action = CloudClient::actionFor(
                $case['operation'],
                $case['status'] === 'timeout' ? null : $case['status'],
                $case['code'] ?? null,
                ($case['field'] ?? null) === 'name',
            );

            $this->assertSame($case['action'], $action->value, (string) json_encode($case));
        }
    }
}
