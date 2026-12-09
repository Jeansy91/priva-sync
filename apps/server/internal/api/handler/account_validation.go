package handler

import (
	"strings"
	"unicode"
	"unicode/utf8"

	"golang.org/x/text/unicode/norm"
)

// Limits shared by every path that takes a username or password from a caller.
const (
	// minPasswordLen is the policy for any password a user chooses. Counted in
	// bytes, as it always has been here.
	minPasswordLen = 12
	// maxPasswordLen bounds what reaches Argon2: hashing cost grows with input,
	// so an unbounded password is a cheap way to burn CPU and memory.
	maxPasswordLen = 1024

	minUsernameLen = 3
	maxUsernameLen = 64
	// maxLoginUsernameLen is deliberately looser than maxUsernameLen. Names
	// created before the length rule must still be able to sign in; this only
	// keeps absurd strings out of login_attempts and the audit log.
	maxLoginUsernameLen = 254
)

// passwordPolicyViolation checks a new password against the one policy used by
// setup, password change and password reset. It returns the error code and
// message for the response, or empty strings when the password is acceptable.
// tooShortCode lets each endpoint keep the code its clients already map.
func passwordPolicyViolation(password, tooShortCode string) (code, msg string) {
	if len(password) < minPasswordLen {
		return tooShortCode, "password must be at least 12 characters"
	}
	if len(password) > maxPasswordLen {
		return ErrPasswordTooLong, "password must be at most 1024 bytes"
	}
	return "", ""
}

// normalizeUsername trims, NFC-normalises and validates a username. Letters
// and digits of any script are allowed plus '.', '_' and '-'; the first rune
// must be a letter or digit. NFC keeps visually identical spellings from being
// stored as different names. The returned message is empty when valid.
func normalizeUsername(raw string) (name, msg string) {
	if !utf8.ValidString(raw) {
		return "", "username is not valid UTF-8"
	}
	name = norm.NFC.String(strings.TrimSpace(raw))
	n := utf8.RuneCountInString(name)
	if n < minUsernameLen || n > maxUsernameLen {
		return "", "username must be 3 to 64 characters"
	}
	for i, r := range name {
		switch {
		case unicode.IsLetter(r) || unicode.IsDigit(r):
		case i > 0 && (r == '.' || r == '_' || r == '-'):
		default:
			return "", "username may contain letters, digits, '.', '_' and '-' and must start with a letter or digit"
		}
	}
	return name, ""
}
