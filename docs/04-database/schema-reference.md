# Schema Reference — Remote Studio (v1)

Concrete table/column reference for Phase 1 (authoritative for app-db tests). Full DDL: database-design.md.

| Table | PK | Purpose | Notes |
|---|---|---|---|
| schema_migrations | version | migration bookkeeping | applied_at ms epoch |
| app_settings | setting_id | global settings values | tagged-typed JSON values |
| protocol_profiles | protocol | per-protocol override maps | settings_json map |
| server_settings | (profile_id, setting_id) | per-server overrides | FK → connection_profiles ON DELETE CASCADE |
| setting_definitions | setting_id | keywords/description overrides | registry stays source of truth |
| connection_profiles | id | server profiles | auth_json references vault secret ids |
| credential_metadata | secret_id | secret metadata | no ciphertext here |
| vault_secrets | secret_id | nonce + ciphertext blobs | FK → credential_metadata |
| known_hosts | id | host key fingerprints | UNIQUE(host,port,key_type) |
| session_history | id | connection history | end_reason enum-text |
| audit_events | id | security/ops audit | Phase 7 writer |

Value encoding: `{"t":"bool|int|float|string|enum|path|duration|bytes|secretref","v":...}` — validated against registry on read/write.
