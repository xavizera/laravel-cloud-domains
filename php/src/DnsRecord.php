<?php

namespace Xavizera\CloudDomains;

use Illuminate\Contracts\Support\Arrayable;
use JsonSerializable;

/**
 * A DNS record for the customer to publish.
 *
 * @implements Arrayable<string, string>
 */
final readonly class DnsRecord implements Arrayable, JsonSerializable
{
    /**
     * @param  string  $purpose  One of "ownership", "certificate" or "origin".
     */
    public function __construct(
        public string $type,
        public string $name,
        public string $value,
        public string $purpose,
    ) {}

    /**
     * @return array{type: string, name: string, value: string, purpose: string}
     */
    public function toArray(): array
    {
        return ['type' => $this->type, 'name' => $this->name, 'value' => $this->value, 'purpose' => $this->purpose];
    }

    /**
     * @return array{type: string, name: string, value: string, purpose: string}
     */
    public function jsonSerialize(): array
    {
        return $this->toArray();
    }
}
