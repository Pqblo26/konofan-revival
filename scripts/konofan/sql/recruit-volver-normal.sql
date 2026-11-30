-- Deshace recruit-solo-prueba-*.sql: Recruit vuelve a los banners que había antes de la prueba.
begin;
delete from gacha.banners;
insert into gacha.banners select * from gacha.banners_antes_prueba;
commit;
select count(*) as banners_restaurados from gacha.banners;
