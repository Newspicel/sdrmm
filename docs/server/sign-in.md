---
title: Sign-in and roles
description: Configure OIDC authentication and map provider groups to Viewer, Operator, and Admin roles.
---

Map OIDC provider groups (Pocket ID, Authelia, Authentik, Keycloak, etc.) to roles:

| Role | Permissions |
|---|---|
| **Viewer** | Watch and listen (read-only canvas) |
| **Operator** | Edit workspaces, tune, decode, transmit |
| **Admin** | All permissions plus phones, accounts, secrets, diagnostics |

The [shared token](configuration.md#token) continues working as Admin so scripts, MCP clients, and provider outages never lock you out.

## Provider setup

Create an OIDC client:

- **Redirect URL:** `https://sdr.example.org/api/auth/callback`
- **Logout URL** (optional): `https://sdr.example.org/`
- **Scopes:** `openid profile email groups`

Public clients work (PKCE is always enabled); leave client secret unset if unused.

## Server setup

```sh
export SDRMM_OIDC_CLIENT_SECRET='from-the-provider'
sdrmm --bind 0.0.0.0:8080 \
  --public-url https://sdr.example.org \
  --oidc-issuer https://id.example.org \
  --oidc-client-id sdrmm \
  --oidc-admin-group sdr-admins \
  --oidc-operator-group radio
```

| Flag | Env var | Purpose |
|---|---|---|
| `--public-url` | `SDRMM_PUBLIC_URL` | Public browser URL |
| `--oidc-issuer` | `SDRMM_OIDC_ISSUER` | Provider issuer URL |
| `--oidc-client-id` | `SDRMM_OIDC_CLIENT_ID` | Client ID |
| `--oidc-client-secret` | `SDRMM_OIDC_CLIENT_SECRET` | Client secret (optional) |
| `--oidc-admin-group` | `SDRMM_OIDC_ADMIN_GROUPS` | Admin groups (repeatable / comma-separated) |
| `--oidc-operator-group` | `SDRMM_OIDC_OPERATOR_GROUPS` | Operator groups |
| `--oidc-viewer-group` | `SDRMM_OIDC_VIEWER_GROUPS` | Viewer groups |
| `--oidc-default-role` | `SDRMM_OIDC_DEFAULT_ROLE` | Fallback role (default: deny) |
| `--oidc-groups-claim` | `SDRMM_OIDC_GROUPS_CLAIM` | Groups claim name (default `groups`) |

The highest matching group wins. Groups come from the ID token or userinfo endpoint. Sessions last 12 hours and survive restarts; role changes apply at next sign-in.

> [!NOTE]
> On Tailscale, use [tsidp](https://github.com/tailscale/tsidp) to authenticate with tailnet identities.
