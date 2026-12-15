#!/usr/bin/env bash
# One-time: create a self-signed "Baton Local" code-signing identity in its own keychain, so
# macOS permissions (Accessibility, Input Monitoring) survive rebuilds. install.sh uses it
# automatically. The keychain has an empty password and holds only this key.
set -euo pipefail
KC=baton-signing.keychain
KC_PATH=~/Library/Keychains/$KC-db
if [ -e "$KC_PATH" ]; then echo "Already set up: $KC_PATH"; exit 0; fi
D=$(mktemp -d); trap 'rm -rf "$D"' EXIT
cat > "$D/c.cnf" <<CNF
[req]
distinguished_name=dn
x509_extensions=ext
prompt=no
[dn]
CN=Baton Local
[ext]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
CNF
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -keyout "$D/k.pem" -out "$D/c.pem" -days 3650 -config "$D/c.cnf" 2>/dev/null
/usr/bin/openssl pkcs12 -export -inkey "$D/k.pem" -in "$D/c.pem" -out "$D/b.p12" -passout pass:baton -name "Baton Local"
security create-keychain -p "" "$KC"
security set-keychain-settings "$KC"
security unlock-keychain -p "" "$KC"
security import "$D/b.p12" -k "$KC" -P baton -T /usr/bin/codesign -A >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k "" "$KC" >/dev/null
security list-keychains -d user -s $(security list-keychains -d user | tr -d '"') "$KC_PATH"
echo "Created \"Baton Local\" in $KC_PATH. Run install.sh, then grant Accessibility to Baton once more."
