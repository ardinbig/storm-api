-- Acquire shared locks without granting the API UPDATE on operational controls
-- or financial tables. The migration owner must not be the runtime role.
CREATE FUNCTION public.pilot_lock_manager(actor_id uuid) RETURNS SETOF uuid
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT u.id FROM public.users u JOIN public.pilot_stations p ON p.station_id = u.id
    WHERE u.id = actor_id AND u.role = 'user' AND p.enabled FOR SHARE OF u, p
$$;

CREATE FUNCTION public.pilot_lock_operator(actor_id uuid) RETURNS SETOF uuid
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT a.station_id FROM public.agent_accounts a
    JOIN public.pilot_stations p ON p.station_id = a.station_id
    JOIN public.users u ON u.id = p.station_id
    WHERE a.id = actor_id AND a.password IS NOT NULL AND p.enabled AND u.role = 'user'
    FOR SHARE OF a, p, u
$$;

CREATE FUNCTION public.pilot_lock_pause() RETURNS SETOF boolean
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT writes_paused FROM public.pilot_controls WHERE singleton FOR SHARE
$$;

CREATE FUNCTION public.pilot_lock_price(product_code text) RETURNS SETOF uuid
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT active_price_id FROM public.pilot_fuel_products WHERE code = product_code FOR SHARE
$$;

REVOKE EXECUTE ON FUNCTION public.pilot_lock_manager(uuid), public.pilot_lock_operator(uuid),
    public.pilot_lock_pause(), public.pilot_lock_price(text) FROM PUBLIC;
