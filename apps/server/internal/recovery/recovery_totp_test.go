package recovery_test

import (
	"context"
	"testing"

	"privasync/server/internal/recovery"
	"privasync/server/internal/storage"
)

// The sidecar never carries the TOTP seed, so a recovered account comes back
// without 2FA (it has to be set up again) rather than with a leaked or
// half-restored second factor.
func TestRecover_UserComesBackWithoutTOTP(t *testing.T) {
	fx := newFixture(t)
	ctx := context.Background()
	u := fx.createUser(t)

	secret := "JBSWY3DPEHPK3PXP"
	if err := fx.users.UpdateTOTP(ctx, u.ID, &secret, true); err != nil {
		t.Fatalf("enable totp: %v", err)
	}
	withTOTP, err := fx.users.FindByID(ctx, u.ID)
	if err != nil {
		t.Fatalf("find user: %v", err)
	}
	if err := storage.NewService(fx.dataDir).WriteUserMeta(withTOTP); err != nil {
		t.Fatalf("write sidecar: %v", err)
	}

	if _, err := fx.pool.Exec(ctx, `DELETE FROM users WHERE id = $1`, u.ID); err != nil {
		t.Fatalf("wipe user: %v", err)
	}
	if _, err := recovery.RunAll(ctx, fx.pool, fx.dataDir); err != nil {
		t.Fatalf("recovery: %v", err)
	}

	got, err := fx.users.FindByID(ctx, u.ID)
	if err != nil {
		t.Fatalf("find recovered user: %v", err)
	}
	if got.TOTPEnabled || got.TOTPSecret != nil {
		t.Errorf("recovered user must start without 2FA, got enabled=%v secret set=%v",
			got.TOTPEnabled, got.TOTPSecret != nil)
	}
}
