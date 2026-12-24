package clouddomains

import "uuid"

// Listeners receive these events after the change commits, once per change.
type (
	// DomainPreVerified means that a zero downtime domain is verified and
	// resolves. Ask the customer to publish its origin records now, which are
	// in Domain.DNSRecords from here on.
	DomainPreVerified struct{ Domain Domain }

	// DomainActivated means that a domain is ready to serve its owner.
	DomainActivated struct{ Domain Domain }

	// DomainDeactivated means that an active domain no longer resolves, because
	// it is being removed or is gone from Laravel Cloud.
	DomainDeactivated struct{ Domain Domain }

	// DomainNeedsAttention means that the setup of a domain failed, or that an
	// active domain is no longer fully verified. Domain.Reason tells which.
	DomainNeedsAttention struct{ Domain Domain }

	// DomainNeedsOperator means that a domain can't continue until you fix the
	// problem in Domain.OperatorError. Never show it to customers.
	DomainNeedsOperator struct{ Domain Domain }

	// DomainRemoved means that a domain was removed and its hostname is free
	// again. Its row no longer exists.
	DomainRemoved struct {
		ID                 uuid.UUID
		Hostname           string
		OwnerType, OwnerID string
	}
)
