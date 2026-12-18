# Shroud Go updater

Ed25519-signed update manifests + SHA-256 artifact verification, offline by default. No unsigned auto-install.

```sh
go test ./...
go build ./cmd/shroud-updater

# signing / checking
shroud-updater keygen --private signing.key --public release.pub
shroud-updater sign --manifest manifest.json --key signing.key --out manifest.signed.json
shroud-updater verify --signed manifest.signed.json --public release.pub
shroud-updater check --signed manifest.signed.json --public release.pub \
  --current 0.1.0 --platform linux --arch amd64 --kind cli
```

Manifest envelope signs the exact base64-decoded JSON payload bytes; any edit to the payload or signature is rejected. `CheckUpdate` enforces strict version increase and refuses rollback below the last seen version. `VerifyArtifactFile` checks size + SHA-256 before installing anything.
