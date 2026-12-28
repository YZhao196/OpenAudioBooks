# Security

Report a vulnerability privately through **Security → Report a vulnerability** on
[the GitHub repository](https://github.com/YZhao196/OpenAudioBooks/security), not in a public issue.

## Signing releases

Until a key is set up, the updater only checks installers against the hash GitHub publishes.

1. `openssl genpkey -algorithm ed25519 -out update-signing.pem`, and keep that file offline.
2. Store its contents as the repository secret `UPDATE_SIGNING_KEY`.
3. Put the public key in `UPDATE_PUBLIC_KEY` in `src-tauri/src/update.rs`. In Git Bash:
   `openssl pkey -in update-signing.pem -pubout -outform DER | tail -c 32 | xxd -p -c 32`

From the next build on, the app refuses releases whose `SHA256SUMS.txt` is not signed by that key.
