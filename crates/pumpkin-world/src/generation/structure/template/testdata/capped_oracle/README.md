# Oracle of the capped processor

The two programs run on the classes of the Minecraft 26.3 server jar (sha1
`33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c`) and its bundled libraries.

- `CappedOracle.java` writes `capped_oracle.jsonl`: the blocks that `CappedProcessor.finalizeProcessing`
  picks for a seed, a position, a list size and a limit, when the delegate changes the block at
  index `i` if `i % 3 != 1`.
- `TrailRuinsOracle.java` writes `trail_ruins_oracle.jsonl`: `StructureTemplate.processBlockInfos`
  for a trail ruins template with its processor list, and the suspicious blocks that the two
  `capped` processors place.

`tools/vanilla-oracle` writes `ocean_ruin_oracle.jsonl` from the 26.4.1 jar: its README has the
command.

`CappedProcessor.finalizeProcessing` reads the seed from `ServerLevel`, which the programs cannot
make. They run its few lines on the vanilla random, limit, shuffle and delegate instead.

```bash
unzip -q server.jar 'META-INF/versions/*' 'META-INF/libraries/*' -d jar
unzip -q jar/META-INF/versions/26.3/server-26.3.jar 'data/minecraft/*' -d vanilla
CP=$(find jar -name '*.jar' | tr '\n' ':')
javac -d classes -cp "$CP" CappedOracle.java TrailRuinsOracle.java
java -cp "classes:$CP" CappedOracle > capped_oracle.jsonl
java -cp "classes:$CP" TrailRuinsOracle vanilla/data/minecraft trail_ruins/buildings/group_hall_1 \
  trail_ruins_houses_archaeology 42 100 20 -300 | sed 's/^.*\[STDOUT\]: //'
```
