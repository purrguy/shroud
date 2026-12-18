package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"strings"

	"github.com/purrguy/shroud/updater"
)

func usage() {
	fmt.Fprintf(os.Stderr, `usage: shroud-updater <command> [flags]

commands:
  keygen    generate an Ed25519 keypair
  sign      sign a manifest JSON file into an envelope
  verify    verify a signed manifest envelope
  checksum  print SHA-256 and size for an artifact
  check     verify a signed update manifest and pick an artifact
`)
}

func readTrim(path string) (string, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(string(data)), nil
}

func cmdKeygen(args []string) error {
	fs := flag.NewFlagSet("keygen", flag.ContinueOnError)
	privatePath := fs.String("private", "", "path to write base64 Ed25519 private key")
	publicPath := fs.String("public", "", "path to write base64 Ed25519 public key")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *privatePath == "" || *publicPath == "" {
		return fmt.Errorf("--private and --public are required")
	}
	pub, priv, err := updater.GenerateKeyPair()
	if err != nil {
		return err
	}
	if err := os.WriteFile(*privatePath, []byte(updater.EncodePrivateKey(priv)+"\n"), 0o600); err != nil {
		return err
	}
	if err := os.WriteFile(*publicPath, []byte(updater.EncodePublicKey(pub)+"\n"), 0o644); err != nil {
		return err
	}
	fmt.Printf("public key: %s\n", updater.EncodePublicKey(pub))
	return nil
}

func cmdSign(args []string) error {
	fs := flag.NewFlagSet("sign", flag.ContinueOnError)
	manifestPath := fs.String("manifest", "", "unsigned manifest JSON file")
	keyPath := fs.String("key", "", "base64 Ed25519 private key file")
	outPath := fs.String("out", "-", "output envelope path, or - for stdout")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *manifestPath == "" || *keyPath == "" {
		return fmt.Errorf("--manifest and --key are required")
	}
	data, err := os.ReadFile(*manifestPath)
	if err != nil {
		return err
	}
	var manifest updater.Manifest
	decoder := json.NewDecoder(strings.NewReader(string(data)))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&manifest); err != nil {
		return fmt.Errorf("parse manifest: %w", err)
	}
	encodedKey, err := readTrim(*keyPath)
	if err != nil {
		return err
	}
	privateKey, err := updater.DecodePrivateKey(encodedKey)
	if err != nil {
		return err
	}
	signed, err := updater.SignManifest(manifest, privateKey)
	if err != nil {
		return err
	}
	if *outPath == "-" {
		_, err = os.Stdout.Write(append(signed, '\n'))
		return err
	}
	return os.WriteFile(*outPath, append(signed, '\n'), 0o644)
}

func cmdVerify(args []string) error {
	fs := flag.NewFlagSet("verify", flag.ContinueOnError)
	signedPath := fs.String("signed", "", "signed manifest envelope file")
	pubPath := fs.String("public", "", "base64 Ed25519 public key file")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *signedPath == "" || *pubPath == "" {
		return fmt.Errorf("--signed and --public are required")
	}
	envelope, err := os.ReadFile(*signedPath)
	if err != nil {
		return err
	}
	encoded, err := readTrim(*pubPath)
	if err != nil {
		return err
	}
	publicKey, err := updater.DecodePublicKey(encoded)
	if err != nil {
		return err
	}
	manifest, err := updater.VerifyEnvelope(envelope, publicKey)
	if err != nil {
		return err
	}
	fmt.Printf("signature ok: version=%s channel=%s artifacts=%d\n", manifest.Version, manifest.Channel, len(manifest.Artifacts))
	return nil
}

func cmdChecksum(args []string) error {
	fs := flag.NewFlagSet("checksum", flag.ContinueOnError)
	filePath := fs.String("file", "", "artifact file")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *filePath == "" {
		return fmt.Errorf("--file is required")
	}
	hash, size, err := updater.HashFile(*filePath)
	if err != nil {
		return err
	}
	fmt.Printf("%s\t%d\n", hash, size)
	return nil
}

func cmdCheck(args []string) error {
	fs := flag.NewFlagSet("check", flag.ContinueOnError)
	signedPath := fs.String("signed", "", "signed manifest envelope file")
	pubPath := fs.String("public", "", "base64 Ed25519 public key file")
	current := fs.String("current", "", "current installed version, e.g. 0.1.0")
	lastSeen := fs.String("last-seen", "", "highest version previously seen (rollback guard)")
	platform := fs.String("platform", "linux", "artifact platform (linux, windows, android)")
	arch := fs.String("arch", "amd64", "artifact architecture (amd64, arm64)")
	kind := fs.String("kind", "cli", "artifact kind (cli, desktop, apk)")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *signedPath == "" || *pubPath == "" || *current == "" {
		return fmt.Errorf("--signed, --public and --current are required")
	}
	envelope, err := os.ReadFile(*signedPath)
	if err != nil {
		return err
	}
	encoded, err := readTrim(*pubPath)
	if err != nil {
		return err
	}
	publicKey, err := updater.DecodePublicKey(encoded)
	if err != nil {
		return err
	}
	manifest, err := updater.VerifyEnvelope(envelope, publicKey)
	if err != nil {
		return err
	}
	if err := updater.CheckUpdate(manifest, *current, *lastSeen); err != nil {
		return err
	}
	artifact, err := updater.SelectArtifact(manifest, *platform, *arch, *kind)
	if err != nil {
		return err
	}
	fmt.Printf("update %s available: %s\nsha256=%s\nsize=%d\n", manifest.Version, artifact.URL, artifact.SHA256, artifact.Size)
	return nil
}

func main() {
	if len(os.Args) < 2 {
		usage()
		os.Exit(2)
	}
	commands := map[string]func([]string) error{
		"keygen":   cmdKeygen,
		"sign":     cmdSign,
		"verify":   cmdVerify,
		"checksum": cmdChecksum,
		"check":    cmdCheck,
	}
	runCommand, ok := commands[os.Args[1]]
	if !ok {
		usage()
		os.Exit(2)
	}
	if err := runCommand(os.Args[2:]); err != nil {
		fmt.Fprintf(os.Stderr, "shroud-updater: %v\n", err)
		os.Exit(1)
	}
}
