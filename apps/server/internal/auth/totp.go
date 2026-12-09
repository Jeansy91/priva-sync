package auth

import (
	"fmt"
	"time"

	"github.com/pquerna/otp"
	"github.com/pquerna/otp/totp"
)

// GenerateTOTPSecret creates a new TOTP secret for a user.
// Returns the secret and the image URL (for the QR code).
func GenerateTOTPSecret(issuer, username string) (secret string, otpauthURL string, err error) {
	key, err := totp.Generate(totp.GenerateOpts{
		Issuer:      issuer,
		AccountName: username,
		Algorithm:   otp.AlgorithmSHA1,
		Digits:      otp.DigitsSix,
		Period:      30,
	})
	if err != nil {
		return "", "", fmt.Errorf("generating totp key: %w", err)
	}
	return key.Secret(), key.URL(), nil
}

const totpPeriod = 30

// ValidateTOTPStep reports whether a TOTP code is valid for the given secret
// and returns the time step it belongs to. Tolerates one period of drift
// (±30 seconds). Callers record the step to refuse replays.
func ValidateTOTPStep(secret, code string) (int64, bool) {
	cur := time.Now().Unix() / totpPeriod
	for step := cur - 1; step <= cur+1; step++ {
		valid, err := totp.ValidateCustom(code, secret, time.Unix(step*totpPeriod, 0), totp.ValidateOpts{
			Period:    totpPeriod,
			Skew:      0,
			Digits:    otp.DigitsSix,
			Algorithm: otp.AlgorithmSHA1,
		})
		if err != nil {
			return 0, false
		}
		if valid {
			return step, true
		}
	}
	return 0, false
}

// ValidateTOTPCode reports whether a TOTP code is valid for the given secret.
// Tolerates one period of drift (±30 seconds).
func ValidateTOTPCode(secret, code string) bool {
	_, ok := ValidateTOTPStep(secret, code)
	return ok
}
