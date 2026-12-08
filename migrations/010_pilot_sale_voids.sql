CREATE TABLE fuel_sale_voids (
    sale_id UUID PRIMARY KEY REFERENCES fuel_sales(id),
    manager_id UUID NOT NULL REFERENCES users(id),
    operation_id UUID NOT NULL,
    reason VARCHAR(240) NOT NULL CHECK (reason = btrim(reason) AND reason <> ''),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT pilot_void_operation_unique UNIQUE (manager_id, operation_id)
);

CREATE TRIGGER pilot_sale_voids_append_only BEFORE UPDATE OR DELETE ON fuel_sale_voids
    FOR EACH ROW EXECUTE FUNCTION reject_pilot_history_change();
