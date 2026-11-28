-- Keep the replay identity on the created row so the write and its receipt
-- cannot commit independently. Pre-existing users have no provisioning key.
ALTER TABLE users
    ADD COLUMN provisioned_by UUID,
    ADD COLUMN provisioning_key VARCHAR(128),
    ADD CONSTRAINT users_provisioning_receipt_pair
        CHECK ((provisioned_by IS NULL) = (provisioning_key IS NULL)),
    ADD CONSTRAINT users_provisioning_receipt_unique
        UNIQUE (provisioned_by, provisioning_key);
