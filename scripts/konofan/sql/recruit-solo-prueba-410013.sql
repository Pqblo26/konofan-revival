-- 30/11/2026, pedido por Pablo: en Recruit, solo los banners que hay que probar (ahora el LIMIT 410013,
-- «Staff Character Special Set Recruit»). Guarda las filas actuales de gacha.banners en
-- gacha.banners_antes_prueba para poder volver con recruit-volver-normal.sql.
begin;
drop table if exists gacha.banners_antes_prueba;
create table gacha.banners_antes_prueba as table gacha.banners;
delete from gacha.banners;
insert into gacha.banners (gacha_id, enabled, sort_order, daily, note)
values (410013, true, 0, false, 'prueba LIMIT 30/11');
commit;
select (select count(*) from gacha.banners_antes_prueba) as guardadas, gacha_id, enabled from gacha.banners;
