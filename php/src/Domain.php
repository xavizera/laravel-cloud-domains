<?php

namespace Xavizera\CloudDomains;

use Illuminate\Database\Eloquent\Concerns\HasUuids;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Database\Eloquent\Relations\MorphTo;
use Illuminate\Support\Carbon;
use Xavizera\CloudDomains\Enums\Cloudflare;
use Xavizera\CloudDomains\Enums\DomainReason;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Enums\OperatorError;
use Xavizera\CloudDomains\Enums\WwwRedirect;

/**
 * A hostname that belongs to one owner.
 *
 * @property string $id
 * @property string $owner_type
 * @property int|string $owner_id
 * @property string $hostname
 * @property bool $zero_downtime
 * @property Cloudflare $cloudflare
 * @property WwwRedirect|null $www_redirect
 * @property bool $wildcard
 * @property DomainState $state
 * @property DomainReason|null $reason
 * @property OperatorError|null $operator_error
 * @property string $environment_id
 * @property string|null $cloud_id
 * @property int $attempt
 * @property Carbon|null $create_sent_at
 * @property Carbon|null $create_refused_at
 * @property string|null $hostname_status
 * @property string|null $ssl_status
 * @property string|null $origin_status
 * @property list<array{type: string, name: string, value: string, purpose: string}>|null $dns_records
 * @property Carbon|null $activated_at
 * @property Carbon|null $checked_at
 * @property Carbon|null $next_check_at
 * @property Carbon|null $created_at
 * @property Carbon|null $updated_at
 * @property-read Model|null $owner
 */
class Domain extends Model
{
    use HasUuids;

    protected $table = 'cloud_domains';

    protected $guarded = [];

    protected $hidden = ['operator_error', 'environment_id', 'cloud_id', 'attempt', 'create_sent_at', 'create_refused_at'];

    public function getConnectionName(): ?string
    {
        return $this->connection ?? config('cloud-domains.database');
    }

    /**
     * @return MorphTo<Model, $this>
     */
    public function owner(): MorphTo
    {
        return $this->morphTo();
    }

    /**
     * Get the DNS records that Laravel Cloud asks the customer to publish. Empty until it has created the domain.
     *
     * @return list<DnsRecord>
     */
    public function dnsRecords(): array
    {
        return array_map(
            fn (array $record) => new DnsRecord($record['type'], $record['name'], $record['value'], $record['purpose']),
            $this->dns_records ?? [],
        );
    }

    /**
     * Determine if the domain is fully connected. A pre-verified domain resolves too, before that.
     */
    public function isActive(): bool
    {
        return $this->state === DomainState::Active;
    }

    /**
     * Queue a check of the domain. If its setup failed, this starts the setup again.
     */
    public function verify(): void
    {
        app(DomainLifecycle::class)->requestCheck($this);
    }

    /**
     * Stop resolving the domain now, and queue its removal from Laravel Cloud.
     */
    public function remove(): void
    {
        app(DomainLifecycle::class)->requestRemoval($this);
    }

    /**
     * @internal
     */
    public function options(): DomainOptions
    {
        return new DomainOptions($this->zero_downtime, $this->cloudflare, $this->www_redirect, $this->wildcard);
    }

    protected function casts(): array
    {
        return [
            'zero_downtime' => 'boolean',
            'cloudflare' => Cloudflare::class,
            'www_redirect' => WwwRedirect::class,
            'wildcard' => 'boolean',
            'state' => DomainState::class,
            'reason' => DomainReason::class,
            'operator_error' => OperatorError::class,
            'attempt' => 'integer',
            'dns_records' => 'array',
            'create_sent_at' => 'datetime',
            'create_refused_at' => 'datetime',
            'activated_at' => 'datetime',
            'checked_at' => 'datetime',
            'next_check_at' => 'datetime',
        ];
    }
}
