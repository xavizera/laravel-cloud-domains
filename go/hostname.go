package clouddomains

import (
	"fmt"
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

// checkOptions reports why a hostname can't have the options.
func checkOptions(hostname string, options Options, reserved []string) error {
	switch options.Cloudflare {
	case "", CloudflareNone, CloudflareDNS, CloudflareProxy:
	default:
		return fmt.Errorf("clouddomains: unknown Cloudflare option %q", options.Cloudflare)
	}

	switch options.WWWRedirect {
	case "":
	case RootToWWW, WWWToRoot:
		if strings.HasPrefix(hostname, "www.") {
			return ErrInvalidHostname
		}
		if _, err := parseHostname("www."+hostname, reserved); err != nil {
			return err
		}
	default:
		return fmt.Errorf("clouddomains: unknown WWWRedirect option %q", options.WWWRedirect)
	}

	if options.Wildcard {
		for _, pattern := range reserved {
			// This matches *.example.com below example.com too.
			if isBelow(strings.ToLower(strings.TrimSpace(pattern)), hostname) {
				return ErrReservedHostname
			}
		}
	}

	return nil
}

func isBelow(hostname, parent string) bool { return strings.HasSuffix(hostname, "."+parent) }

// parentsOf lists the hostnames above a hostname, from the nearest to the last
// two labels.
func parentsOf(hostname string) []string {
	var parents []string
	for {
		_, hostname, _ = strings.Cut(hostname, ".")
		if !strings.Contains(hostname, ".") {
			return parents
		}
		parents = append(parents, hostname)
	}
}
