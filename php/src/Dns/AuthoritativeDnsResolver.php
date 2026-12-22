<?php

namespace Xavizera\CloudDomains\Dns;

/**
 * Asks a domain's own nameservers, because other resolvers may remember for a long time that a new record doesn't exist.
 *
 * Queries use TCP, since forged UDP answers could fake a proof of ownership. Customers choose their nameservers,
 * so only public addresses are contacted.
 *
 * @internal
 */
final class AuthoritativeDnsResolver implements DnsResolver
{
    private const MAX_SERVERS = 3;

    private const TIMEOUT = 2;

    private const TYPE_TXT = 16;

    private const CLASS_IN = 1;

    public function __construct(private readonly SystemDnsResolver $system) {}

    public function txt(string $name): array
    {
        foreach (array_slice($this->nameservers($name), 0, self::MAX_SERVERS) as $server) {
            $address = gethostbyname($server);

            if (! self::isPublic($address)) {
                continue;
            }

            $values = $this->query($address, $name);

            if ($values !== null && $values !== []) {
                return $values;
            }

            // The server answered that there is nothing, so its neighbors would say the same.
            if ($values === []) {
                break;
            }
        }

        // The record may be behind a CNAME, or the nameservers may be out of reach.
        return $this->system->txt($name);
    }

    /**
     * Read the TXT values from a DNS response, or return null if it isn't a valid answer to the query.
     *
     * @return list<string>|null
     */
    public static function parse(string $packet, int $id): ?array
    {
        $header = strlen($packet) >= 12 ? unpack('nid/nflags/nquestions/nanswers', $packet) : false;

        if ($header === false || $header['id'] !== $id || ($header['flags'] & 0x8000) === 0) {
            return null;
        }

        $code = $header['flags'] & 0x000F;

        if ($code !== 0) {
            // 3 means that the name doesn't exist. Anything else is a server problem.
            return $code === 3 ? [] : null;
        }

        $offset = 12;
        $values = [];

        for ($i = 0; $i < $header['questions']; $i++) {
            $offset = self::skipName($packet, $offset);

            if ($offset === null) {
                return null;
            }

            $offset += 4;
        }

        for ($i = 0; $i < $header['answers']; $i++) {
            $offset = self::skipName($packet, $offset);

            if ($offset === null || strlen($packet) < $offset + 10) {
                return null;
            }

            $record = unpack('ntype/nclass/Nttl/nlength', $packet, $offset);
            $offset += 10;

            if ($record === false || strlen($packet) < $offset + $record['length']) {
                return null;
            }

            if ($record['type'] === self::TYPE_TXT && $record['class'] === self::CLASS_IN) {
                $values[] = self::text(substr($packet, $offset, $record['length']));
            }

            $offset += $record['length'];
        }

        return $values;
    }

    public static function isPublic(string $address): bool
    {
        return filter_var($address, FILTER_VALIDATE_IP, FILTER_FLAG_IPV4 | FILTER_FLAG_GLOBAL_RANGE) !== false;
    }

    /**
     * Find the nameservers of the closest zone that contains the name.
     *
     * @return list<string>
     */
    private function nameservers(string $name): array
    {
        $labels = explode('.', $name);

        // The first label is our own prefix, and the last is a top-level domain.
        for ($i = 0; $i < count($labels) - 1; $i++) {
            $records = @dns_get_record(implode('.', array_slice($labels, $i)).'.', DNS_NS);
            $servers = array_values(array_filter(array_column($records ?: [], 'target'), is_string(...)));

            if ($servers !== []) {
                return $servers;
            }
        }

        return [];
    }

    /**
     * @return list<string>|null
     */
    private function query(string $address, string $name): ?array
    {
        $id = random_int(0, 0xFFFF);
        $question = '';

        foreach (explode('.', $name) as $label) {
            $question .= chr(strlen($label)).$label;
        }

        $packet = pack('nnnnnn', $id, 0, 1, 0, 0, 0).$question."\0".pack('nn', self::TYPE_TXT, self::CLASS_IN);
        $socket = @stream_socket_client("tcp://{$address}:53", $code, $message, self::TIMEOUT);

        if ($socket === false) {
            return null;
        }

        try {
            fwrite($socket, pack('n', strlen($packet)).$packet);

            $deadline = microtime(true) + self::TIMEOUT;
            $length = @unpack('n', $this->read($socket, 2, $deadline) ?? '');
            $response = $length === false ? null : $this->read($socket, $length[1], $deadline);

            return $response === null ? null : self::parse($response, $id);
        } finally {
            fclose($socket);
        }
    }

    /**
     * Read exactly this many bytes, however slowly the server sends them, until the deadline.
     *
     * @param  resource  $socket
     */
    private function read($socket, int $length, float $deadline): ?string
    {
        $data = '';

        while (strlen($data) < $length) {
            $left = $deadline - microtime(true);

            if ($left <= 0) {
                return null;
            }

            stream_set_timeout($socket, (int) $left, (int) (($left - (int) $left) * 1_000_000));

            $chunk = fread($socket, max(1, $length - strlen($data)));

            if ($chunk === false || $chunk === '') {
                return null;
            }

            $data .= $chunk;
        }

        return $data;
    }

    private static function skipName(string $packet, int $offset): ?int
    {
        while (isset($packet[$offset])) {
            $length = ord($packet[$offset]);

            if ($length === 0) {
                return $offset + 1;
            }

            // A pointer to a name elsewhere in the packet ends this one.
            if (($length & 0xC0) === 0xC0) {
                return $offset + 2;
            }

            $offset += $length + 1;
        }

        return null;
    }

    /**
     * Join the parts of a TXT value, which holds at most 255 bytes in each.
     */
    private static function text(string $data): string
    {
        $text = '';

        for ($offset = 0; $offset < strlen($data); $offset += $length + 1) {
            $length = ord($data[$offset]);
            $text .= substr($data, $offset + 1, $length);
        }

        return $text;
    }
}
