package it.edennetworkitalia.hellomod;

import net.minecraft.client.renderer.entity.PigRenderer;
import net.neoforged.api.distmarker.Dist;
import net.neoforged.bus.api.IEventBus;
import net.neoforged.fml.common.Mod;
import net.neoforged.neoforge.client.registries.DependentDeferredRegister;

@Mod(value = HelloMod.MOD_ID, dist = Dist.CLIENT)
public final class HelloModClient {
    private static final DependentDeferredRegister.EntityRenderers ENTITY_RENDERERS =
            DependentDeferredRegister.createEntityRenderers(HelloMod.NAMESPACE);

    static {
        ENTITY_RENDERERS.registerRenderer(HelloMod.GREETER, PigRenderer::new);
    }

    public HelloModClient(IEventBus modBus) {
        ENTITY_RENDERERS.register(modBus);
    }
}
