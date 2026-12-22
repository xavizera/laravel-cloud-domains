package clouddomains

import (
	"regexp"
	"strings"
)

const maxHostname = 253

var (
	label  = regexp.MustCompile(`\A[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\z`)
	number = regexp.MustCompile(`\A[0-9]+\z`)
)

// parseHostname normalizes a hostname that a customer entered.
func parseHostname(hostname string, reserved []string) (string, error) {
	hostname, ok := normalizeHostname(hostname)
	if !ok {
		return "", ErrInvalidHostname
	}

	for _, pattern := range reserved {
		pattern = strings.ToLower(strings.TrimSpace(pattern))
		if hostname == pattern || strings.HasPrefix(pattern, "*.") && strings.HasSuffix(hostname, pattern[1:]) {
			return "", ErrReservedHostname
		}
	}

	return hostname, nil
}

// normalizeHostname reports false if the hostname can't be a customer's domain.
func normalizeHostname(hostname string) (string, bool) {
	hostname = strings.TrimSuffix(strings.ToLower(strings.Trim(hostname, " \t\n\r\x00\v")), ".")
	if len(hostname) > maxHostname {
		return "", false
	}

	labels := strings.Split(hostname, ".")
	for _, l := range labels {
		if !label.MatchString(l) {
			return "", false
		}
	}

	// The last label of an IPv4 address is a number, and no top-level domain is.
	if len(labels) < 2 || number.MatchString(labels[len(labels)-1]) {
		return "", false
	}

	return hostname, true
}
