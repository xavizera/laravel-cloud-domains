<?php

namespace Xavizera\CloudDomains\Enums;

enum DomainState: string
{
    case AwaitingOwnership = 'awaiting_ownership';
    case Provisioning = 'provisioning';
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
        return [self::PendingDns, self::PendingTls, self::Active];
    }

    /**
     * The states in which this package has work of its own to do.
     *
     * @return list<self>
     */
    public static function processed(): array
    {
        return [self::AwaitingOwnership, self::Provisioning, self::Removing];
    }
}
