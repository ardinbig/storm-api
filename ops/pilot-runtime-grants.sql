-- Run once after migrations as the dedicated database's object owner:
-- psql "$MIGRATOR_DATABASE_URL" -v ON_ERROR_STOP=1 -v runtime_role=storm_pilot_runtime -f ops/pilot-runtime-grants.sql
-- The login role must already exist, with no privileged memberships or grants.
BEGIN;
GRANT USAGE ON SCHEMA public TO :"runtime_role";
GRANT SELECT (id, username, password, role) ON public.users TO :"runtime_role";
GRANT SELECT (id, agent_ref, password, station_id) ON public.agent_accounts TO :"runtime_role";
GRANT SELECT (station_id, enabled) ON public.pilot_stations TO :"runtime_role";
GRANT SELECT ON public._sqlx_migrations, public.pilot_fuel_products, public.pilot_fuel_prices,
    public.station_shifts, public.fuel_sales, public.fuel_sale_voids, public.pilot_revoked_sessions TO :"runtime_role";
REVOKE INSERT ON public.station_shifts FROM :"runtime_role";
GRANT INSERT (id, station_id, opened_by) ON public.station_shifts TO :"runtime_role";
GRANT INSERT ON public.fuel_sales, public.fuel_sale_voids, public.pilot_revoked_sessions TO :"runtime_role";
GRANT UPDATE (closed_at, closed_by) ON public.station_shifts TO :"runtime_role";
GRANT EXECUTE ON FUNCTION public.pilot_lock_manager(uuid), public.pilot_lock_operator(uuid),
    public.pilot_lock_pause(), public.pilot_lock_price(text) TO :"runtime_role";
COMMIT;
