mod forecast;
mod harbor;

use forecast::Forecast;
use harbor::{Boat, Harbor};

fn main() {
    let harbor = Harbor::new("Puerto Azul", 2.4);
    let boat = Boat { name: "Ballena".into(), draft: 2.6 };
    let forecast = Forecast::for_day(&harbor, 172);

    println!("{} can leave {}:", boat.name, harbor.name);
    for window in forecast.windows(&boat) {
        println!("  {} to {}, {:.1} m", window.opens, window.closes, window.highest);
    }
}
