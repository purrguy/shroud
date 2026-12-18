package updater

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func testManifest() Manifest {
	return Manifest{
		Version:     "0.2.0",
		Channel:     "stable",
		PublishedAt: "2026-12-18T00:00:00Z",
		Notes:       "test build",
		Artifacts: []Artifact{
			{
				Platform: "linux",
				Arch:     "amd64",
				Kind:     "cli",
				URL:      "https://example.invalid/shroud-linux-amd64",
				SHA256:   strings.Repeat("a", 64),
				Size:     123,
			},
		},
	}
}

func TestSignVerifyAndTamperRejection(t *testing.T) {
	pub, priv, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	signed, err := SignManifest(testManifest(), priv)
	if err != nil {
		t.Fatal(err)
	}
	manifest, err := VerifyEnvelope(signed, pub)
	if err != nil {
		t.Fatalf("valid manifest rejected: %v", err)
	}
	if manifest.Version != "0.2.0" {
		t.Fatalf("unexpected version %q", manifest.Version)
	}

	// Tamper with one character in the payload.
	tampered := append([]byte(nil), signed...)
	start := strings.Index(string(tampered), `"payload": "`)
	if start < 0 {
		t.Fatal("payload field not found")
	}
	index := start + len(`"payload": "`)
	if tampered[index] == 'A' {
		tampered[index] = 'B'
	} else {
		tampered[index] = 'A'
	}
	if _, err := VerifyEnvelope(tampered, pub); err == nil {
		t.Fatal("tampered payload was accepted")
	}

	// Tamper with signature.
	var badSig Envelope
	if err := json.Unmarshal(signed, &badSig); err != nil {
		t.Fatal(err)
	}
	if strings.HasSuffix(badSig.Signature, "AA") {
		badSig.Signature = badSig.Signature[:len(badSig.Signature)-2] + "BB"
	} else {
		badSig.Signature = badSig.Signature[:len(badSig.Signature)-2] + "AA"
	}
	badBytes, err := json.Marshal(badSig)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := VerifyEnvelope(badBytes, pub); err == nil {
		t.Fatal("tampered signature was accepted")
	}

	// Wrong key.
	otherPub, _, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := VerifyEnvelope(signed, otherPub); err == nil {
		t.Fatal("manifest accepted under wrong public key")
	}
}

func TestVerifyArtifactFile(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "artifact.bin")
	data := []byte("shroud artifact bytes")
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	hash, size, err := HashFile(path)
	if err != nil {
		t.Fatal(err)
	}
	artifact := Artifact{
		Platform: "linux",
		Arch:     "amd64",
		Kind:     "cli",
		URL:      "https://example.invalid/artifact",
		SHA256:   hash,
		Size:     size,
	}
	if err := VerifyArtifactFile(path, artifact); err != nil {
		t.Fatalf("valid artifact rejected: %v", err)
	}
	artifact.SHA256 = strings.Repeat("0", 64)
	if err := VerifyArtifactFile(path, artifact); err == nil {
		t.Fatal("wrong hash accepted")
	}
}

func TestUpdateMonotonicityAndRollback(t *testing.T) {
	manifest := testManifest()
	if err := CheckUpdate(manifest, "0.1.0", ""); err != nil {
		t.Fatalf("valid update rejected: %v", err)
	}
	if err := CheckUpdate(manifest, "0.2.0", ""); err == nil {
		t.Fatal("same version accepted as update")
	}
	if err := CheckUpdate(manifest, "0.3.0", ""); err == nil {
		t.Fatal("older version accepted as update")
	}
	if err := CheckUpdate(manifest, "0.1.0", "0.3.0"); err == nil {
		t.Fatal("rollback below last seen accepted")
	}
	if err := CheckUpdate(manifest, "0.1.0", "0.2.0"); err != nil {
		t.Fatalf("non-rollback update rejected: %v", err)
	}
}

func TestParseVersionComparison(t *testing.T) {
	a, err := parseVersion("v1.2.3")
	if err != nil {
		t.Fatal(err)
	}
	b, err := parseVersion("1.2.2")
	if err != nil {
		t.Fatal(err)
	}
	if compareVersions(a, b) <= 0 {
		t.Fatal("1.2.3 should be newer than 1.2.2")
	}
}

func TestRejectEmptyOrInvalidManifest(t *testing.T) {
	_, priv, err := GenerateKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	bad := testManifest()
	bad.Version = ""
	if _, err := SignManifest(bad, priv); err == nil {
		t.Fatal("empty version signed")
	}
	bad = testManifest()
	bad.Artifacts[0].SHA256 = "not-a-hash"
	if _, err := SignManifest(bad, priv); err == nil {
		t.Fatal("bad hash signed")
	}
}
