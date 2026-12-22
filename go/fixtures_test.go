package clouddomains_test

import (
	"errors"
	"testing"

	clouddomains "github.com/xavizera/laravel-cloud-domains/go"
)

func TestHostnames(t *testing.T) {
	file := fixture[struct {
		Reserved []string
		Cases    []struct{ Input, Normalized, Error string }
	}](t, "hostnames.json")

	codes := map[string]error{
		"":                  nil,
		"invalid_hostname":  clouddomains.ErrInvalidHostname,
		"reserved_hostname": clouddomains.ErrReservedHostname,
	}

	for _, test := range file.Cases {
		want, known := codes[test.Error]
		if !known {
			t.Fatalf("unknown error code %q", test.Error)
		}
		got, err := clouddomains.ParseHostname(test.Input, file.Reserved)
		if got != test.Normalized || !errors.Is(err, want) {
			t.Errorf("%q: got %q and %v, want %q and %v", test.Input, got, err, test.Normalized, want)
		}
	}
}

func TestStatuses(t *testing.T) {
	file := fixture[struct {
		Cases []struct {
			Hostname *string `json:"hostname_status"`
			SSL      *string `json:"ssl_status"`
			Origin   *string `json:"origin_status"`
			State    clouddomains.State
			Reason   clouddomains.Reason
		}
	}](t, "statuses.json")

	for i, test := range file.Cases {
		state, reason := clouddomains.StateFor(test.Hostname, test.SSL, test.Origin)
		if state != test.State || deref(reason) != test.Reason {
			t.Errorf("case %d: got %s and %s, want %s and %s", i, state, deref(reason), test.State, test.Reason)
		}
	}
}
