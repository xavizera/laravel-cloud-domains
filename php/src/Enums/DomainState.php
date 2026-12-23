<?php

namespace Xavizera\CloudDomains\Enums;

enum DomainState: string
{
    case Provisioning = 'provisioning';
    case PreVerifying = 'pre_verifying';
    case PreVerified = 'pre_verified';
    case PendingDns = 'pending_dns';
    case PendingTls = 'pending_tls';
    case Active = 'active';
    case NeedsAttention = 'needs_attention';
    case Removing = 'removing';

    /**
     * The states in which Laravel Cloud's own checks decide what happens next.
     *
     * @return list<self>
     */
    public static function polled(): array
    {
        return [...self::pending(), self::Active];
    }

    /**
     * The states of a setup that Laravel Cloud is still checking.
     *
     * @return list<self>
     */
    public static function pending(): array
    {
        return [self::PreVerifying, self::PreVerified, self::PendingDns, self::PendingTls];
    }

    /**
     * The states in which a domain resolves to its owner.
     *
     * @return list<self>
     */
    public static function resolved(): array
    {
        return [self::PreVerified, self::Active];
    }

    /**
     * The states in which this package has work of its own to do.
     *
     * @return list<self>
     */
    public static function processed(): array
    {
        return [self::Provisioning, self::Removing];
    }
}
