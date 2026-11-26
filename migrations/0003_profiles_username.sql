-- P2-02: remote login username on every connection profile.
-- NOT NULL DEFAULT '' keeps existing rows loadable; validation rejects
-- empty usernames at the model layer (no schema backfill of fake users).
ALTER TABLE connection_profiles ADD COLUMN username TEXT NOT NULL DEFAULT '';
