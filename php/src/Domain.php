<?php

namespace Xavizera\CloudDomains;

use Illuminate\Database\Eloquent\Concerns\HasUuids;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Database\Eloquent\Relations\MorphTo;
use Illuminate\Support\Carbon;
use Xavizera\CloudDomains\Enums\DomainReason;
use Xavizera\CloudDomains\Enums\DomainState;
use Xavizera\CloudDomains\Enums\OperatorError;

/**
 * One owner's claim to a hostname.
 *
 * @property string $id
 * @property string $owner_type
 * @property int|string $owner_id
 * @property string $hostname
 * @property string|null $proven_hostname
 * @property string $token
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
 * @property Carbon|null $verified_at
 * @property Carbon|null $activated_at
 * @property Carbon|null $checked_at
 * @property Carbon|null $next_check_at
 * @property Carbon|null $expires_at
 * @property Carbon|null $created_at
 * @property Carbon|null $updated_at
 * @property-read Model|null $owner
 */
class Domain extends Model
{
    use HasUuids;

    protected $table = 'cloud_domains';

    protected $guarded = [];

    protected $hidden = ['token', 'operator_error', 'environment_id', 'cloud_id', 'attempt', 'create_sent_at', 'create_refused_at', 'proven_hostname'];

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
     * Get the DNS records that the customer has to publish now.
     *
     * @return list<DnsRecord>
     */
    public function dnsRecords(): array
    {
        if (! $this->isVerified()) {
            return [new DnsRecord('TXT', $this->challengeName(), $this->token, 'ownership')];
        }

        return array_map(
            fn (array $record) => new DnsRecord($record['type'], $record['name'], $record['value'], $record['purpose']),
            $this->dns_records ?? [],
        );
    }

    /**
     * Determine if the owner has proven that they control the hostname.
     */
    public function isVerified(): bool
    {
        return $this->proven_hostname !== null;
    }

    /**
     * Determine if the domain may serve its owner.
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
    public function challengeName(): string
    {
        return Hostname::CHALLENGE_PREFIX.$this->hostname;
    }

    protected function casts(): array
    {
        return [
            'state' => DomainState::class,
            'reason' => DomainReason::class,
            'operator_error' => OperatorError::class,
            'attempt' => 'integer',
            'dns_records' => 'array',
            'create_sent_at' => 'datetime',
            'create_refused_at' => 'datetime',
            'verified_at' => 'datetime',
            'activated_at' => 'datetime',
            'checked_at' => 'datetime',
            'next_check_at' => 'datetime',
            'expires_at' => 'datetime',
        ];
    }
}
