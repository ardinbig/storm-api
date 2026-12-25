-- A close is a one-way transition. Keep the original manager, station and
-- clock time, including when privileged operational SQL bypasses the API.
CREATE FUNCTION public.enforce_pilot_shift_close_once() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF OLD.closed_at IS NOT NULL OR NEW.closed_at IS NULL
        OR NEW.closed_by IS DISTINCT FROM OLD.station_id
        OR NEW.id IS DISTINCT FROM OLD.id
        OR NEW.station_id IS DISTINCT FROM OLD.station_id
        OR NEW.opened_by IS DISTINCT FROM OLD.opened_by
        OR NEW.opened_at IS DISTINCT FROM OLD.opened_at THEN
        RAISE EXCEPTION 'pilot shift can be closed once by its station manager'
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER pilot_shift_close_once BEFORE UPDATE ON public.station_shifts
    FOR EACH ROW EXECUTE FUNCTION public.enforce_pilot_shift_close_once();
