# Tides

When the water is high enough to leave the **harbor**.

```sh
cargo run
```

Everything starts with a harbor and a boat:

```rust
let harbor = Harbor::new("Puerto Azul", 2.4);
let forecast = Forecast::for_day(&harbor, 172);
```

1. Measure the harbor at the lowest tide.
2. Say how far under the water your boat reaches.
