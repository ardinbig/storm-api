-- Station enrollment is an explicit operations decision, not a JWT entitlement.
CREATE TABLE pilot_stations (
    station_id UUID PRIMARY KEY REFERENCES users (id),
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);
