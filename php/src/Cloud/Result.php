<?php

namespace Xavizera\CloudDomains\Cloud;

use Xavizera\CloudDomains\Enums\OperatorError;

/**
 * @internal
 */
final readonly class Result
{
    /**
     * @param  list<CloudDomain>  $domains
     */
    public function __construct(
        public Action $action,
        public array $domains = [],
        public ?OperatorError $error = null,
        public ?int $retryAfter = null,
    ) {}

    public function ok(): bool
    {
        return $this->action === Action::Ok;
    }

    public function domain(): ?CloudDomain
    {
        return $this->domains[0] ?? null;
    }

    public function findById(string $id): ?CloudDomain
    {
        foreach ($this->domains as $domain) {
            if ($domain->id === $id) {
                return $domain;
            }
        }

        return null;
    }

    public function findByName(string $name): ?CloudDomain
    {
        foreach ($this->domains as $domain) {
            if (strtolower($domain->name) === $name) {
                return $domain;
            }
        }

        return null;
    }
}
