# bevy-bombadil

Property-based testing for Bevy apps, inspired by [Bombadil](https://github.com/antithesishq/bombadil).
It explores input sequences, checks properties after each update, and shrinks failures to traces you can replay.

Try the [headless example](examples/check_app.rs) with Bevy 0.20.1:

```sh
cargo run --example check_app
```

The example’s **property** says the selection must stay in range. Its **action source** offers Tab and Escape without prescribing their order. The explorer finds the missing wraparound, prints the shortened **trace**, then replays it on a fresh app without consulting the action source.

See the [usage guide](docs/usage.md) to test your own app, run a seed campaign, or inspect a failure.

Licensed under [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
