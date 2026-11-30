-- Deshace recruit-solo-prueba-*.sql: Recruit vuelve a los banners de antes de la prueba. Sin copia
-- guardada (o vacía) la tabla queda vacía, que es «todos los banners del maestro».
begin;
delete from gacha.banners;
do $$ begin
  if to_regclass('gacha.banners_antes_prueba') is not null then
    insert into gacha.banners select * from gacha.banners_antes_prueba;
  end if;
end $$;
commit;
select count(*) as banners_restaurados from gacha.banners;
