# Authentication and keys

Gateway and proxies authenticate each other. Every one of them has its own **Ed25519 key pair**.

Each proxy proves its identity to the gateway:

- The **proxy** keeps the **private key** (`private_key` in its config).
- The **gateway** knows the **public key** under the proxy's name (`[gateway.pubkeys]`).

When a proxy connects, the gateway sends a random challenge (nonce). The proxy signs it together with a value derived from the current TLS session, and the gateway checks the signature with the stored public key. The private key never leaves the proxy host. If authentication fails, the gateway does not say why: an unknown name and a wrong key look the same to the proxy.

The gateway proves its identity to the proxies in the same way:

- The **gateway** keeps its **private key** (`private_key` in its config).
- Every **proxy** knows the gateway's **public key** (`gateway_pubkey`). It refuses to talk to any other gateway.

## Generate a key pair

Use one key pair **per proxy** and one for the **gateway**. With OpenSSL 1.1.1 or newer:

```bash
openssl genpkey -algorithm ed25519 -out web.pem -outpubkey web.pub.pem
```

- `web.pem` is the private key (PKCS#8, PEM). Copy it **only** to the proxy host.
- `web.pub.pem` is the public key (SubjectPublicKeyInfo, PEM). Copy it to the gateway host.

For the gateway, do the same on the gateway host with the names `gateway.pem` and `gateway.pub.pem`. Copy `gateway.pub.pem` to every proxy host, over a channel you trust such as SSH: the proxies rely on it.

If your OpenSSL does not know `-outpubkey`, derive the public key in a second step:

```bash
openssl genpkey -algorithm ed25519 -out web.pem
openssl pkey -in web.pem -pubout -out web.pub.pem
```

Protect the private key: it must be readable by the user that runs the proxy, and by nobody else.

```bash
sudo install -m 0640 -o root -g srp web.pem /etc/srp/keys/web.pem
```

## Configure

On the **proxy** (`/etc/srp/proxy-web.toml`):

```toml
[proxy]
name = "web"
private_key = "keys/web.pem"
gateway_pubkey = "keys/gateway.pub.pem"
# …
```

On the **gateway** (`/etc/srp/gateway.toml`), one line per proxy. The name on the left must be the proxy's `name`:

```toml
[gateway]
private_key = "keys/gateway.pem"
# …

[gateway.pubkeys]
"web"  = "keys/web.pub.pem"
"game" = "keys/game.pub.pem"
```

Relative paths are resolved against the working directory of the process (`/etc/srp` with the systemd units).

The gateway reads all public keys at startup and refuses to start if one of them cannot be read or is not a valid Ed25519 public key. It also rejects known weak keys.

## Add, replace or revoke a key

1. Change `[gateway.pubkeys]` on the gateway (add, replace or remove the entry).
2. Restart the gateway (`sudo systemctl restart srp_gateway`). All proxies reconnect automatically if they run under systemd or Docker with a restart policy.
3. When you replace a key, install the new private key on the proxy and restart it.

To replace the **gateway's** key, install the new public key on every proxy host as well. Until then, the proxies refuse the gateway.

A proxy that is already connected stays connected until the gateway restarts, even if you have removed its key from the file.

## Sample keys

The keys in `examples/keys/` are public in the repository. They exist **only** for local tests and the examples. Never use them in a real deployment.
