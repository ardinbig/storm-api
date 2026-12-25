-- Option A does not reuse legacy prices, consumptions or wallet effects.
-- Store quantities in milliliters and unit prices in millionths of CDF/liter.

CREATE TABLE pilot_fuel_products (
    code VARCHAR(64) PRIMARY KEY CHECK (code ~ '^[a-z][a-z0-9_-]{0,63}$'),
    active_price_id UUID
);

CREATE TABLE pilot_fuel_prices (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    product_code VARCHAR(64) NOT NULL REFERENCES pilot_fuel_products (code),
    unit_price_micro_cdf BIGINT NOT NULL CHECK (unit_price_micro_cdf > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT pilot_price_product_unique UNIQUE (product_code, id),
    CONSTRAINT pilot_price_snapshot_unique UNIQUE (product_code, id, unit_price_micro_cdf)
);

ALTER TABLE pilot_fuel_products ADD CONSTRAINT pilot_active_price_product_fk
    FOREIGN KEY (code, active_price_id) REFERENCES pilot_fuel_prices (product_code, id);

CREATE TABLE pilot_controls (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    writes_paused BOOLEAN NOT NULL DEFAULT TRUE
);

INSERT INTO pilot_controls DEFAULT VALUES;

CREATE TABLE station_shifts (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    station_id UUID NOT NULL REFERENCES users (id),
    opened_by UUID NOT NULL REFERENCES users (id),
    opened_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    closed_by UUID REFERENCES users (id),
    closed_at TIMESTAMPTZ,
    CONSTRAINT pilot_shift_station_unique UNIQUE (station_id, id),
    CONSTRAINT pilot_shift_close_check CHECK (
        (closed_by IS NULL AND closed_at IS NULL)
        OR (closed_by IS NOT NULL AND closed_at IS NOT NULL AND closed_at >= opened_at)
    )
);

CREATE UNIQUE INDEX pilot_single_open_shift ON station_shifts (station_id) WHERE closed_at IS NULL;

-- The immutable sale itself is the canonical receipt. Resolve a replay by
-- (operator_id, operation_id); do not store a redundant copy of the response.
CREATE TABLE fuel_sales (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    station_id UUID NOT NULL,
    shift_id UUID NOT NULL,
    operator_id UUID NOT NULL REFERENCES agent_accounts (id),
    operation_id UUID NOT NULL,
    product_code VARCHAR(64) NOT NULL,
    price_version_id UUID NOT NULL,
    quantity_ml BIGINT NOT NULL CHECK (quantity_ml > 0),
    unit_price_micro_cdf BIGINT NOT NULL CHECK (unit_price_micro_cdf > 0),
    total_cdf BIGINT NOT NULL CHECK (total_cdf >= 0),
    external_reference VARCHAR(120) CHECK (external_reference = btrim(external_reference) AND external_reference <> ''),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT pilot_sale_operation_unique UNIQUE (operator_id, operation_id),
    CONSTRAINT pilot_sale_shift_scope_fk FOREIGN KEY (station_id, shift_id)
        REFERENCES station_shifts (station_id, id),
    CONSTRAINT pilot_sale_price_snapshot_fk FOREIGN KEY (product_code, price_version_id, unit_price_micro_cdf)
        REFERENCES pilot_fuel_prices (product_code, id, unit_price_micro_cdf),
    CONSTRAINT pilot_sale_cdf_total_check CHECK (
        total_cdf::numeric = div(
            quantity_ml::numeric * unit_price_micro_cdf::numeric + 500000000,
            1000000000
        )
    )
);

CREATE INDEX pilot_fuel_sales_by_shift ON fuel_sales (station_id, shift_id, id);

CREATE FUNCTION reject_pilot_history_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'pilot history is append-only' USING ERRCODE = '55000';
END;
$$;

CREATE TRIGGER pilot_prices_append_only BEFORE UPDATE OR DELETE ON pilot_fuel_prices
    FOR EACH ROW EXECUTE FUNCTION reject_pilot_history_change();
CREATE TRIGGER pilot_sales_append_only BEFORE UPDATE OR DELETE ON fuel_sales
    FOR EACH ROW EXECUTE FUNCTION reject_pilot_history_change();
