// SPDX-License-Identifier: GPL-3.0-only
//! Regenerate the SDK label catalog from the shared runtime's translations.
use minimap_worldmap_waypoints_reworked as rt;
fn line(language: &str, key: &str, value: &str) {
    assert!(!value.contains(['\t', '\n']));
    println!("{language}\t{key}\t{value}");
}
fn main() {
    for language in ["en_us", "ru_ru", "fr_fr", "es_es", "de_de"] {
        rt::set_language(language);
        let base = rt::minimap::Settings::default();
        for (key, button) in rt::SDK_SETTING_ROWS {
            let label = match button {
                20 => rt::tr(
                    "Waypoint initials",
                    "Буквы вейпоинтов",
                    "Initiales des repères",
                    "Iniciales de marcadores",
                    "Wegpunktinitialen",
                )
                .to_owned(),
                21 => rt::tr(
                    "Player marker",
                    "Маркер игрока",
                    "Marqueur du joueur",
                    "Marcador del jugador",
                    "Spielermarkierung",
                )
                .to_owned(),
                22 => rt::tr(
                    "Marker arrow",
                    "Стрела маркера",
                    "Flèche du marqueur",
                    "Flecha del marcador",
                    "Markierungspfeil",
                )
                .to_owned(),
                23 => rt::tr(
                    "Spear material",
                    "Материал копья",
                    "Matériau de la lance",
                    "Material de la lanza",
                    "Speermaterial",
                )
                .to_owned(),
                24 => rt::tr(
                    "Performance panel",
                    "Панель производительности",
                    "Panneau de performance",
                    "Panel de rendimiento",
                    "Leistungsanzeige",
                )
                .to_owned(),
                25 => rt::tr(
                    "Render & LOD borders",
                    "Границы прорисовки и LOD",
                    "Limites de rendu et LOD",
                    "Límites de render y LOD",
                    "Sicht- & LOD-Grenzen",
                )
                .to_owned(),
                26 => rt::tr(
                    "Show entities",
                    "Показывать существ",
                    "Afficher les créatures",
                    "Mostrar criaturas",
                    "Kreaturen anzeigen",
                )
                .to_owned(),
                27 => rt::tr(
                    "Entity labels",
                    "Подписи существ",
                    "Noms des créatures",
                    "Nombres de criaturas",
                    "Kreaturnamen",
                )
                .to_owned(),
                28 => rt::tr(
                    "Hostile mob colour",
                    "Цвет враждебных мобов",
                    "Couleur des monstres",
                    "Color de mobs hostiles",
                    "Farbe feindlicher Mobs",
                )
                .to_owned(),
                29 => rt::tr(
                    "Neutral mob colour",
                    "Цвет нейтральных мобов",
                    "Couleur des mobs neutres",
                    "Color de mobs neutrales",
                    "Farbe neutraler Mobs",
                )
                .to_owned(),
                30 => rt::tr(
                    "Passive mob colour",
                    "Цвет мирных мобов",
                    "Couleur des mobs passifs",
                    "Color de mobs pasivos",
                    "Farbe friedlicher Mobs",
                )
                .to_owned(),
                31 => rt::tr(
                    "Far terrain",
                    "Дальний рельеф",
                    "Terrain lointain",
                    "Terreno lejano",
                    "Fern-Gelände",
                )
                .to_owned(),
                32 => rt::tr(
                    "Show players",
                    "Показывать игроков",
                    "Afficher les joueurs",
                    "Mostrar jugadores",
                    "Spieler anzeigen",
                )
                .to_owned(),
                33 => rt::tr(
                    "Friends on map",
                    "Друзья на карте",
                    "Amis sur la carte",
                    "Amigos en el mapa",
                    "Freunde auf der Karte",
                )
                .to_owned(),
                34 => rt::tr(
                    "Show hostile mobs",
                    "Показывать враждебных мобов",
                    "Afficher les monstres",
                    "Mostrar mobs hostiles",
                    "Feindliche Mobs anzeigen",
                )
                .to_owned(),
                35 => rt::tr(
                    "Show neutral mobs",
                    "Показывать нейтральных мобов",
                    "Afficher les mobs neutres",
                    "Mostrar mobs neutrales",
                    "Neutrale Mobs anzeigen",
                )
                .to_owned(),
                36 => rt::tr(
                    "Show passive mobs",
                    "Показывать мирных мобов",
                    "Afficher les mobs passifs",
                    "Mostrar mobs pasivos",
                    "Friedliche Mobs anzeigen",
                )
                .to_owned(),
                _ => base.labels()[button].split_once(':').map_or_else(
                    || base.labels()[button].clone(),
                    |(name, _)| name.to_owned(),
                ),
            };
            line(language, &format!("mwwr.setting.{key}"), &label);
            for (index, option) in rt::minimap::Settings::options(button).iter().enumerate() {
                line(
                    language,
                    &format!("mwwr.value.{key}.{index}"),
                    &option.option_label(button).unwrap(),
                );
            }
        }
        for (key, value) in [
            (
                "mwwr.setting.open_settings",
                rt::tr(
                    "Settings menu",
                    "Меню настроек",
                    "Menu des paramètres",
                    "Menú de ajustes",
                    "Einstellungsmenü",
                ),
            ),
            (
                "mwwr.action.open_settings",
                rt::tr("Open…", "Открыть…", "Ouvrir…", "Abrir…", "Öffnen…"),
            ),
            (
                "mwwr.setting.cache_ram_mib",
                rt::tr(
                    "Map RAM (MiB)",
                    "RAM карты (МиБ)",
                    "RAM carte (Mio)",
                    "RAM del mapa (MiB)",
                    "Karten-RAM (MiB)",
                ),
            ),
            (
                "mwwr.setting.cache_manager",
                rt::tr(
                    "Saved maps",
                    "Сохранённые карты",
                    "Cartes enregistrées",
                    "Mapas guardados",
                    "Gespeicherte Karten",
                ),
            ),
            (
                "mwwr.action.cache_manager",
                rt::tr(
                    "Manage…",
                    "Управление…",
                    "Gérer…",
                    "Administrar…",
                    "Verwalten…",
                ),
            ),
            (
                "mwwr.setting.reset",
                rt::tr(
                    "Preferences",
                    "Настройки",
                    "Préférences",
                    "Preferencias",
                    "Einstellungen",
                ),
            ),
            (
                "mwwr.action.reset",
                rt::tr(
                    "Reset…",
                    "Сбросить…",
                    "Réinitialiser…",
                    "Restablecer…",
                    "Zurücksetzen…",
                ),
            ),
            (
                "mwwr.key.world_map",
                rt::tr(
                    "Open world map",
                    "Открыть большую карту",
                    "Ouvrir la carte du monde",
                    "Abrir mapa del mundo",
                    "Weltkarte öffnen",
                ),
            ),
            (
                "mwwr.key.waypoints",
                rt::tr(
                    "Waypoints",
                    "Вейпоинты",
                    "Repères",
                    "Marcadores",
                    "Wegpunkte",
                ),
            ),
        ] {
            line(language, key, value);
        }
    }
}
