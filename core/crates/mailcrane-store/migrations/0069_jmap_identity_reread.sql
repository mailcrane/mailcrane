-- Schema v69: read every JMAP identity again (#2498).
--
-- Identities stored before #2486 kept the invisible characters a server put
-- in a name, Reply-To or Bcc name or signature. Their Identity state still
-- matches the server's, so Identity/changes (RFC 8620 §5.2) reports nothing
-- and they would never be read again. Forgetting the state makes the next
-- sync fetch the whole list with Identity/get, which cleans each identity and
-- replaces the stored rows. The rows stay until then, so an account that is
-- offline keeps the identities it can send as.
DELETE FROM jmap_identity_state;
