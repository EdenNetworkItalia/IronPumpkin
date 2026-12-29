package testmod;

import java.util.function.Consumer;
import net.minecraft.core.component.DataComponentType;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.codec.ByteBufCodecs;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload.Type;
import net.minecraft.resources.Identifier;
import net.minecraft.server.network.ConfigurationTask;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.world.effect.MobEffect;
import net.minecraft.world.effect.MobEffectCategory;
import net.minecraft.world.entity.MobCategory;
import net.minecraft.world.entity.ai.attributes.Attribute;
import net.minecraft.world.entity.ai.attributes.Attributes;
import net.minecraft.world.entity.ai.attributes.RangedAttribute;
import net.minecraft.world.entity.animal.pig.Pig;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.StairBlock;
import net.neoforged.bus.api.IEventBus;
import net.neoforged.fml.ModContainer;
import net.neoforged.fml.common.Mod;
import net.neoforged.fml.config.ModConfig;
import net.neoforged.neoforge.common.ModConfigSpec;
import net.neoforged.neoforge.event.entity.EntityAttributeCreationEvent;
import net.neoforged.neoforge.network.configuration.ICustomConfigurationTask;
import net.neoforged.neoforge.network.event.RegisterConfigurationTasksEvent;
import net.neoforged.neoforge.network.event.RegisterPayloadHandlersEvent;
import net.neoforged.neoforge.registries.DeferredRegister;

// The NeoForge counterpart of crates/ironpumpkin-test-mod, for the registry sync and the
// configuration phase. A NeoForge mod id takes no hyphen, so only the namespace is "test-mod".
@Mod("test_mod")
public class TestMod {
    static final String NS = "test-mod";

    record Raw(Type<Raw> type, byte[] data) implements CustomPacketPayload {}

    static Type<Raw> type(String path) {
        return new Type<>(Identifier.fromNamespaceAndPath(NS, path));
    }

    static <B extends FriendlyByteBuf> StreamCodec<B, Raw> codec(Type<Raw> type) {
        return StreamCodec.of((buf, raw) -> buf.writeBytes(raw.data()), buf -> {
            byte[] data = new byte[buf.readableBytes()];
            buf.readBytes(data);
            return new Raw(type, data);
        });
    }

    static final Type<Raw> LICENCE = type("licence");
    static final Type<Raw> GREETING = type("greeting");
    static final Type<Raw> ECHO = type("echo");
    static final Type<Raw> ECHO_REPLY = type("echo_reply");
    static final ConfigurationTask.Type LICENCE_TASK = new ConfigurationTask.Type(NS + ":licence");
    static final ConfigurationTask.Type GREETING_TASK = new ConfigurationTask.Type(NS + ":greeting");

    public TestMod(IEventBus bus, ModContainer container) {
        var blocks = DeferredRegister.createBlocks(NS);
        blocks.registerSimpleBlock("test_block");
        blocks.registerBlock("test_stairs", p -> new StairBlock(Blocks.OAK_PLANKS.defaultBlockState(), p));
        var items = DeferredRegister.createItems(NS);
        items.registerSimpleItem("test_item");
        var entities = DeferredRegister.createEntities(NS);
        var entity = entities.registerEntityType("test_entity", Pig::new, MobCategory.CREATURE);
        var sounds = DeferredRegister.create(Registries.SOUND_EVENT, NS);
        sounds.register("test_sound", SoundEvent::createVariableRangeEvent);
        var effects = DeferredRegister.create(Registries.MOB_EFFECT, NS);
        effects.register("test_effect", () -> new MobEffect(MobEffectCategory.BENEFICIAL, 0x00FF00) {});
        var attributes = DeferredRegister.create(Registries.ATTRIBUTE, NS);
        attributes.<Attribute>register("test_attribute",
                () -> new RangedAttribute("attribute.test-mod.test_attribute", 1.0, 0.0, 1024.0).setSyncable(true));
        var components = DeferredRegister.createDataComponents(Registries.DATA_COMPONENT_TYPE, NS);
        components.<Integer>registerComponentType("test_component",
                b -> b.persistent(com.mojang.serialization.Codec.INT).networkSynchronized(ByteBufCodecs.VAR_INT));
        for (var register : new DeferredRegister<?>[] {blocks, items, entities, sounds, effects, attributes, components}) {
            register.register(bus);
        }

        bus.addListener((EntityAttributeCreationEvent event) ->
                event.put(entity.get(), Pig.createAttributes().add(Attributes.MAX_HEALTH, 20.0).build()));

        var startup = new ModConfigSpec.Builder();
        startup.comment(" Logged from init").define("greeting", "hello");
        container.registerConfig(ModConfig.Type.STARTUP, startup.build(), "test-mod-startup.toml");
        var local = new ModConfigSpec.Builder();
        local.comment(" Read by the common setup").define("verbose", false);
        container.registerConfig(ModConfig.Type.LOCAL, local.build(), "test-mod-local.toml");
        var synced = new ModConfigSpec.Builder();
        synced.comment(" General settings").push("general");
        synced.comment(" Whether the mod is on").define("enabled", true);
        synced.worldRestart().defineInRange("damage", 10L, 0L, 100L);
        synced.pop();
        container.registerConfig(ModConfig.Type.SYNCED, synced.build(), "test-mod-synced.toml");

        bus.addListener((RegisterPayloadHandlersEvent event) -> {
            var registrar = event.registrar("1").optional();
            registrar.configurationBidirectional(LICENCE, codec(LICENCE),
                    (payload, context) -> context.finishCurrentTask(LICENCE_TASK));
            registrar.configurationToClient(GREETING, codec(GREETING));
            registrar.playBidirectional(ECHO, codec(ECHO),
                    (payload, context) -> context.reply(new Raw(ECHO_REPLY, payload.data())));
            registrar.playToClient(ECHO_REPLY, codec(ECHO_REPLY));
        });
        bus.addListener((RegisterConfigurationTasksEvent event) -> {
            if (!event.getListener().hasChannel(LICENCE)) {
                return;
            }
            event.register(new ICustomConfigurationTask() {
                public void run(Consumer<CustomPacketPayload> sender) {
                    sender.accept(new Raw(LICENCE, "licence?".getBytes()));
                }

                public ConfigurationTask.Type type() {
                    return LICENCE_TASK;
                }
            });
            event.register(new ICustomConfigurationTask() {
                public void run(Consumer<CustomPacketPayload> sender) {
                    sender.accept(new Raw(GREETING, "hello".getBytes()));
                    event.getListener().finishCurrentTask(GREETING_TASK);
                }

                public ConfigurationTask.Type type() {
                    return GREETING_TASK;
                }
            });
        });
    }
}
