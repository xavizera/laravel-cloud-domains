<?php

namespace Xavizera\CloudDomains\Tests;

use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Test;
use Xavizera\CloudDomains\Dns\AuthoritativeDnsResolver;
use Xavizera\CloudDomains\Dns\DnsResolver;

final class DnsResolverTest extends TestCase
{
    private const QUESTION = "\x0e_tenant-verify\x07example\x03com\0\0\x10\0\x01";

    #[Test]
    public function the_authoritative_resolver_is_the_default(): void
    {
        $this->assertInstanceOf(AuthoritativeDnsResolver::class, $this->app->make(DnsResolver::class));
    }

    #[Test]
    public function it_reads_every_txt_value_and_joins_long_ones(): void
    {
        $packet = $this->response(0x8400, [
            $this->record(5, "\x05other\0"),
            $this->record(16, "\x05first"),
            $this->record(16, "\xff".str_repeat('a', 255)."\x03bcd"),
        ]);

        $this->assertSame(['first', str_repeat('a', 255).'bcd'], AuthoritativeDnsResolver::parse($packet, 7));
    }

    #[Test]
    public function a_missing_name_has_no_values(): void
    {
        $this->assertSame([], AuthoritativeDnsResolver::parse($this->response(0x8403), 7));
        $this->assertSame([], AuthoritativeDnsResolver::parse($this->response(0x8400), 7));
    }

    #[Test]
    public function it_refuses_answers_to_other_questions_and_failures(): void
    {
        $record = [$this->record(16, "\x05first")];

        $this->assertNull(AuthoritativeDnsResolver::parse($this->response(0x8400, $record), 8));
        $this->assertNull(AuthoritativeDnsResolver::parse($this->response(0x0400, $record), 7));
        $this->assertNull(AuthoritativeDnsResolver::parse($this->response(0x8402), 7));
        $this->assertNull(AuthoritativeDnsResolver::parse($this->response(0x8405), 7));
    }

    #[Test]
    public function a_cut_off_packet_is_never_trusted(): void
    {
        $packet = $this->response(0x8400, [$this->record(16, "\x05first")]);

        for ($length = 0; $length < strlen($packet); $length++) {
            $this->assertNull(AuthoritativeDnsResolver::parse(substr($packet, 0, $length), 7), "Length {$length}");
        }
    }

    #[Test]
    #[DataProvider('addresses')]
    public function only_public_addresses_are_contacted(string $address, bool $public): void
    {
        $this->assertSame($public, AuthoritativeDnsResolver::isPublic($address));
    }

    /**
     * @return iterable<string, array{string, bool}>
     */
    public static function addresses(): iterable
    {
        foreach (['127.0.0.1', '10.0.0.5', '172.16.0.1', '192.168.1.1', '169.254.169.254', '100.64.0.1', '0.0.0.0', 'ns.example.com', ''] as $address) {
            yield "refuse {$address}" => [$address, false];
        }

        yield 'allow' => ['172.64.32.74', true];
    }

    /**
     * @param  list<string>  $records
     */
    private function response(int $flags, array $records = []): string
    {
        return pack('nnnnnn', 7, $flags, 1, count($records), 0, 0).self::QUESTION.implode('', $records);
    }

    private function record(int $type, string $data): string
    {
        return "\xc0\x0c".pack('nnNn', $type, 1, 60, strlen($data)).$data;
    }
}
