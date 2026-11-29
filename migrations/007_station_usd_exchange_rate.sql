-- Only the rate is new; existing station, catalog and sale records are not rewritten.
ALTER TABLE users ADD COLUMN cdf_per_usd NUMERIC;
ALTER TABLE users ADD CONSTRAINT users_valid_cdf_per_usd
    CHECK (cdf_per_usd > 0 AND cdf_per_usd < 1000000 AND scale(cdf_per_usd) <= 4);

COMMENT ON COLUMN users.cdf_per_usd IS 'Optional display rate: CDF for one USD, supplied by the station.';
