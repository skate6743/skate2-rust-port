//! PC port addition: the online free skates over a whole map ("All of New San Van"), as Skate 3
//! Community Edition has them. A game of one stands at a key neither game's data holds
//! ([`catalog::shared_place_key`]), so the players of both meet in it. Its players start at one
//! of the map's own free skate locations; no boundary keeps them there, the streaming follows
//! the skater as in a career, and the game places no objects of its own.
//!
//! These are the worlds of Skate 2 and its downloadable content; a linked Skate 3 data folder's
//! districts have theirs among its online places (`crate::skate3::OnlineSpot`).

use super::super::world_travel::TravelWorld;
use super::{CHALLENGES, SelectedLiveError, SelectedLiveSession, database_world, error};
use crate::challenge::keys::hash64;
use crate::online::catalog::{self, OnlineChallenge};
use skate2_net::protocol::challenge;

/// San Vanelona's place, its title and the free skate location its games start at.
const CITY: (&str, &str) = ("sanvanelona", "New San Van");
const CITY_START: &str = "freeskate_waterfront";

/// The downloadable content worlds' streams and titles.
const CONTENT_WORLDS: [(&str, &str); 5] = [
    ("dlc_community_center", "Community Center"),
    ("dlc_maloofmoneycup", "Maloof Money Cup"),
    ("dlc_school", "Oliver Elementary"),
    ("dlc_rob_fantasy_plaza", "Rob Dyrdek's Fantasy Plaza"),
    ("dlc_parkade", "The Parkade"),
];

/// A free skate over one of Skate 2's worlds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WholeMap {
    /// The place as the menus list it, under its own key.
    pub listed: OnlineChallenge,
    /// The free skate location challenge its games start at and take their world from.
    pub start: u64,
}

/// The place and title of the world a free skate location stands in, for the location its
/// whole-map games start at: the city's is one location, a content world's any.
fn whole_map_of(start: u64, world: &TravelWorld) -> Option<(&'static str, &'static str)> {
    match world {
        TravelWorld::Main | TravelWorld::Keep => (start == hash64(CITY_START)).then_some(CITY),
        TravelWorld::Additional { file, .. } => CONTENT_WORLDS.into_iter().find(|(stream, _)| file.eq_ignore_ascii_case(stream)),
    }
}

impl<T, C> SelectedLiveSession<T, C> {
    /// The whole-map free skates of the worlds this build has: San Vanelona's, then the linked
    /// downloadable content's by title.
    pub(super) fn online_whole_maps(&mut self) -> Result<Vec<WholeMap>, SelectedLiveError> {
        let locations = self.online_database_list(challenge::ONLINE_FREE_SKATE)?;
        let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        let mut maps: Vec<WholeMap> = Vec::new();
        for location in locations {
            let world = database_world(db, location.key).map_or(TravelWorld::Main, |(key, file)| TravelWorld::of_location(&file, key));
            let Some((place, title)) = whole_map_of(location.key, &world) else { continue };
            let key = catalog::shared_place_key(&format!("whole_{place}"));
            if maps.iter().any(|map| map.listed.key == key) {
                continue;
            }
            maps.push(WholeMap { start: location.key, listed: OnlineChallenge { key, title: format!("#All of {title}"), ..location } });
        }
        let city = catalog::shared_place_key(&format!("whole_{}", CITY.0));
        maps.sort_by(|a, b| (a.listed.key != city, &a.listed.title).cmp(&(b.listed.key != city, &b.listed.title)));
        Ok(maps)
    }

    /// The challenge whose data a game at `challenge` reads: a whole map's start, else itself.
    pub(super) fn online_data_challenge(&mut self, challenge: u64) -> Result<u64, SelectedLiveError> {
        self.online_data()?;
        let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        if db.has_collection(CHALLENGES, challenge) {
            return Ok(challenge);
        }
        Ok(self.online_whole_maps()?.into_iter().find(|map| map.listed.key == challenge).map_or(challenge, |map| map.start))
    }

    /// Whether the online place is a whole map: Skate 2's or the linked Skate 3 data's.
    pub(super) fn online_is_whole_map(&mut self, challenge: u64) -> Result<bool, SelectedLiveError> {
        if let Some(spot) = Self::linked_online_spot(challenge) {
            return Ok(spot.is_whole_map());
        }
        Ok(self.online_data_challenge(challenge)? != challenge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_world_has_one_whole_map() {
        let additional = |file: &str| TravelWorld::Additional { file: file.to_owned(), location: 1 };
        assert_eq!(whole_map_of(hash64(CITY_START), &TravelWorld::Main), Some(CITY));
        assert_eq!(whole_map_of(hash64("freeskate_oldtown"), &TravelWorld::Main), None, "the city's games start at one location");
        assert_eq!(whole_map_of(7, &additional("DLC_Parkade")), Some(("dlc_parkade", "The Parkade")));
        assert_eq!(whole_map_of(7, &additional("TrainingFacility")), None, "a sponsor's facility has none");
    }
}
