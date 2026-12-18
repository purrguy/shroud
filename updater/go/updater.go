// Package updater implements Shroud's signed update manifest and artifact
// verification: Ed25519 signatures over an explicit base64 payload, SHA-256
// checksums for artifacts, and version monotonicity/rollback checks.
package updater

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strconv"
	"strings"
)

const (
	MaxEnvelopeBytes = 1 << 20 // 1 MiB
	MaxManifestBytes = 512 << 10
)

type Artifact struct {
	Platform string `json:"platform"`
	Arch     string `json:"arch"`
	Kind     string `json:"kind"` // cli, desktop, apk
	URL      string `json:"url"`
	SHA256   string `json:"sha256"`
	Size     int64  `json:"size"`
}

type Manifest struct {
	Version     string     `json:"version"`
	Channel     string     `json:"channel"`
	PublishedAt string     `json:"published_at,omitempty"`
	Notes       string     `json:"notes,omitempty"`
	Artifacts   []Artifact `json:"artifacts"`
}

// Envelope carries the exact serialized manifest bytes and their Ed25519
// signature. Verification checks the signature over the decoded payload bytes
// before parsing them, so any tampering with the manifest or signature fails.
type Envelope struct {
	Payload   string `json:"payload"`
	Signature string `json:"signature"`
}

func GenerateKeyPair() (ed25519.PublicKey, ed25519.PrivateKey, error) {
	return ed25519.GenerateKey(rand.Reader)
}

func EncodePrivateKey(key ed25519.PrivateKey) string {
	return base64.StdEncoding.EncodeToString(key)
}

func EncodePublicKey(key ed25519.PublicKey) string {
	return base64.StdEncoding.EncodeToString(key)
}

func DecodePrivateKey(encoded string) (ed25519.PrivateKey, error) {
	raw, err := base64.StdEncoding.DecodeString(strings.TrimSpace(encoded))
	if err != nil {
		return nil, fmt.Errorf("decode private key: %w", err)
	}
	if len(raw) != ed25519.PrivateKeySize {
		return nil, fmt.Errorf("private key must be %d bytes, got %d", ed25519.PrivateKeySize, len(raw))
	}
	key := make(ed25519.PrivateKey, ed25519.PrivateKeySize)
	copy(key, raw)
	return key, nil
}

func DecodePublicKey(encoded string) (ed25519.PublicKey, error) {
	raw, err := base64.StdEncoding.DecodeString(strings.TrimSpace(encoded))
	if err != nil {
		return nil, fmt.Errorf("decode public key: %w", err)
	}
	if len(raw) != ed25519.PublicKeySize {
		return nil, fmt.Errorf("public key must be %d bytes, got %d", ed25519.PublicKeySize, len(raw))
	}
	key := make(ed25519.PublicKey, ed25519.PublicKeySize)
	copy(key, raw)
	return key, nil
}

func SignManifest(m Manifest, privateKey ed25519.PrivateKey) ([]byte, error) {
	if len(privateKey) != ed25519.PrivateKeySize {
		return nil, errors.New("invalid Ed25519 private key")
	}
	if err := ValidateManifest(m); err != nil {
		return nil, err
	}
	payload, err := json.Marshal(m)
	if err != nil {
		return nil, err
	}
	signature := ed25519.Sign(privateKey, payload)
	envelope := Envelope{
		Payload:   base64.StdEncoding.EncodeToString(payload),
		Signature: base64.StdEncoding.EncodeToString(signature),
	}
	return json.MarshalIndent(envelope, "", "  ")
}

func VerifyEnvelope(data []byte, publicKey ed25519.PublicKey) (Manifest, error) {
	var manifest Manifest
	if len(publicKey) != ed25519.PublicKeySize {
		return manifest, errors.New("invalid Ed25519 public key")
	}
	if len(data) == 0 {
		return manifest, errors.New("empty manifest envelope")
	}
	if len(data) > MaxEnvelopeBytes {
		return manifest, errors.New("manifest envelope is too large")
	}
	var envelope Envelope
	decoder := json.NewDecoder(strings.NewReader(string(data)))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&envelope); err != nil {
		return manifest, fmt.Errorf("invalid envelope JSON: %w", err)
	}
	if envelope.Payload == "" || envelope.Signature == "" {
		return manifest, errors.New("envelope is missing payload or signature")
	}
	payload, err := base64.StdEncoding.DecodeString(envelope.Payload)
	if err != nil {
		return manifest, fmt.Errorf("invalid payload encoding: %w", err)
	}
	if len(payload) > MaxManifestBytes {
		return manifest, errors.New("manifest payload is too large")
	}
	signature, err := base64.StdEncoding.DecodeString(envelope.Signature)
	if err != nil {
		return manifest, fmt.Errorf("invalid signature encoding: %w", err)
	}
	if len(signature) != ed25519.SignatureSize {
		return manifest, errors.New("invalid signature length")
	}
	if !ed25519.Verify(publicKey, payload, signature) {
		return manifest, errors.New("manifest signature verification failed")
	}
	manifestDecoder := json.NewDecoder(strings.NewReader(string(payload)))
	manifestDecoder.DisallowUnknownFields()
	if err := manifestDecoder.Decode(&manifest); err != nil {
		return Manifest{}, fmt.Errorf("invalid manifest JSON: %w", err)
	}
	if err := ValidateManifest(manifest); err != nil {
		return Manifest{}, err
	}
	return manifest, nil
}

func ValidateManifest(m Manifest) error {
	if strings.TrimSpace(m.Version) == "" {
		return errors.New("manifest version is required")
	}
	if _, err := parseVersion(m.Version); err != nil {
		return fmt.Errorf("manifest version: %w", err)
	}
	if strings.TrimSpace(m.Channel) == "" {
		return errors.New("manifest channel is required")
	}
	if len(m.Artifacts) == 0 {
		return errors.New("manifest must contain at least one artifact")
	}
	seen := make(map[string]struct{}, len(m.Artifacts))
	for i, artifact := range m.Artifacts {
		if strings.TrimSpace(artifact.Platform) == "" || strings.TrimSpace(artifact.Arch) == "" ||
			strings.TrimSpace(artifact.Kind) == "" || strings.TrimSpace(artifact.URL) == "" {
			return fmt.Errorf("artifact %d is missing required fields", i)
		}
		if !validSHA256(artifact.SHA256) {
			return fmt.Errorf("artifact %d has invalid sha256", i)
		}
		if artifact.Size < 0 {
			return fmt.Errorf("artifact %d has negative size", i)
		}
		key := artifact.Platform + "/" + artifact.Arch + "/" + artifact.Kind
		if _, exists := seen[key]; exists {
			return fmt.Errorf("duplicate artifact %s", key)
		}
		seen[key] = struct{}{}
	}
	return nil
}

func SelectArtifact(m Manifest, platform, arch, kind string) (Artifact, error) {
	for _, artifact := range m.Artifacts {
		if artifact.Platform == platform && artifact.Arch == arch && artifact.Kind == kind {
			return artifact, nil
		}
	}
	return Artifact{}, fmt.Errorf("no artifact for %s/%s/%s", platform, arch, kind)
}

func HashFile(path string) (string, int64, error) {
	file, err := os.Open(filepath.Clean(path))
	if err != nil {
		return "", 0, err
	}
	defer file.Close()
	hasher := sha256.New()
	size, err := io.Copy(hasher, file)
	if err != nil {
		return "", 0, err
	}
	return hex.EncodeToString(hasher.Sum(nil)), size, nil
}

func VerifyArtifactFile(path string, artifact Artifact) error {
	if !validSHA256(artifact.SHA256) {
		return errors.New("artifact has invalid expected sha256")
	}
	info, err := os.Stat(filepath.Clean(path))
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() {
		return errors.New("artifact is not a regular file")
	}
	if artifact.Size > 0 && info.Size() != artifact.Size {
		return fmt.Errorf("artifact size mismatch: expected %d, got %d", artifact.Size, info.Size())
	}
	actual, _, err := HashFile(path)
	if err != nil {
		return err
	}
	if subtle.ConstantTimeCompare([]byte(strings.ToLower(actual)), []byte(strings.ToLower(artifact.SHA256))) != 1 {
		return fmt.Errorf("artifact sha256 mismatch: expected %s, got %s", artifact.SHA256, actual)
	}
	return nil
}

// CheckUpdate enforces that a signed manifest advertises a strictly newer
// version than currentVersion and does not roll back below lastSeenVersion.
func CheckUpdate(m Manifest, currentVersion, lastSeenVersion string) error {
	if err := ValidateManifest(m); err != nil {
		return err
	}
	current, err := parseVersion(currentVersion)
	if err != nil {
		return fmt.Errorf("current version: %w", err)
	}
	next, err := parseVersion(m.Version)
	if err != nil {
		return err
	}
	if compareVersions(next, current) <= 0 {
		return fmt.Errorf("manifest version %s is not newer than current %s", m.Version, currentVersion)
	}
	if strings.TrimSpace(lastSeenVersion) != "" {
		lastSeen, err := parseVersion(lastSeenVersion)
		if err != nil {
			return fmt.Errorf("last seen version: %w", err)
		}
		if compareVersions(next, lastSeen) < 0 {
			return fmt.Errorf("manifest version %s is older than last seen %s (rollback refused)", m.Version, lastSeenVersion)
		}
	}
	return nil
}

func validSHA256(value string) bool {
	if len(value) != 64 {
		return false
	}
	_, err := hex.DecodeString(value)
	return err == nil
}

type version struct {
	parts [3]int
	pre   string
}

func parseVersion(raw string) (version, error) {
	var parsed version
	trimmed := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(raw), "v"))
	if trimmed == "" {
		return parsed, errors.New("empty version")
	}
	if idx := strings.IndexByte(trimmed, '+'); idx >= 0 {
		trimmed = trimmed[:idx]
	}
	if idx := strings.IndexByte(trimmed, '-'); idx >= 0 {
		parsed.pre = trimmed[idx+1:]
		trimmed = trimmed[:idx]
	}
	parts := strings.Split(trimmed, ".")
	if len(parts) < 1 || len(parts) > 3 {
		return parsed, fmt.Errorf("invalid version %q", raw)
	}
	for i, part := range parts {
		value, err := strconv.Atoi(part)
		if err != nil || value < 0 {
			return parsed, fmt.Errorf("invalid version %q", raw)
		}
		parsed.parts[i] = value
	}
	return parsed, nil
}

func compareVersions(a, b version) int {
	for i := 0; i < 3; i++ {
		if a.parts[i] < b.parts[i] {
			return -1
		}
		if a.parts[i] > b.parts[i] {
			return 1
		}
	}
	if a.pre == b.pre {
		return 0
	}
	if a.pre == "" {
		return 1
	}
	if b.pre == "" {
		return -1
	}
	return strings.Compare(a.pre, b.pre)
}
