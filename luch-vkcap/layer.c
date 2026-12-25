// VK_LAYER_LUCH_capture: hands luch-kms a game's frame as the game finishes it, before the compositor waits for it, puts
// it on the screen and luch-kms sees the flip (a Steam Deck: 5.6 ms median, 9 at most, plus 1 to notice).
// At vkQueuePresentKHR the picture is copied, on the game's own queue right behind its frame, into a buffer both share;
// the copy's sync file goes along, so luch-kms' GPU work waits for it on the GPU. Nothing here blocks the game: with
// nobody listening, or every buffer taken, the present goes on as it was.
// On only with LUCH_VKCAPTURE=1 in the game's environment (the manifest's enable_environment).
// SPDX-License-Identifier: GPL-3.0-or-later
#define _GNU_SOURCE
#include <drm_fourcc.h>
#include <errno.h>
#include <pthread.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include <vulkan/vulkan.h>
#include <vulkan/vk_layer.h>
#include "vkcap.h"

#define SAY(...) do { fprintf(stderr, "luch-vkcap: " __VA_ARGS__); fputc('\n', stderr); } while (0)
#define KEY(h) (*(void **)(h)) // the loader's dispatch table: the same for an instance or device and what it makes
#define EXPORT __attribute__((visibility("default")))
#define MAX_IMAGES 16

typedef struct Inst { void *key; VkInstance h; PFN_vkGetInstanceProcAddr gipa; struct Inst *next; } Inst;

#define DEV_FNS(X) X(DestroyDevice) X(GetDeviceQueue) X(GetDeviceQueue2) X(CreateSwapchainKHR) X(DestroySwapchainKHR) \
    X(GetSwapchainImagesKHR) X(QueuePresentKHR) X(QueueSubmit) X(CreateImage) X(DestroyImage) X(AllocateMemory) \
    X(FreeMemory) X(BindImageMemory) X(GetImageMemoryRequirements) X(GetMemoryFdKHR) X(GetImageSubresourceLayout) \
    X(CreateSemaphore) X(DestroySemaphore) X(GetSemaphoreFdKHR) X(CreateFence) X(DestroyFence) X(ResetFences) \
    X(GetFenceStatus) X(WaitForFences) X(CreateCommandPool) X(DestroyCommandPool) X(ResetCommandPool) \
    X(AllocateCommandBuffers) X(BeginCommandBuffer) X(EndCommandBuffer) X(CmdPipelineBarrier) X(CmdCopyImage) \
    X(GetImageDrmFormatModifierPropertiesEXT) X(SetHdrMetadataEXT)

typedef struct {
    VkImage img; VkDeviceMemory mem; int fd;
    VkCommandPool pool; VkCommandBuffer cmd; VkFence fence; VkSemaphore done;
    int taken, submitted;
} Buf;

typedef struct Swap {
    VkSwapchainKHR h; VkFormat format; uint32_t w, h_px, nits; int readable, colour;
    uint32_t n; VkImage img[MAX_IMAGES]; VkSemaphore present[MAX_IMAGES];
    Buf buf[VKCAP_BUFFERS]; int have, broken; uint32_t family; uint64_t gen, modifier; uint32_t offset[VKCAP_BUFFERS], pitch[VKCAP_BUFFERS];
    struct Swap *next;
} Swap;

typedef struct Dev {
    void *key; VkDevice h; VkPhysicalDevice phys; Inst *inst; int able;
    PFN_vkGetDeviceProcAddr gdpa; PFN_vkSetDeviceLoaderData set_loader;
#define X(n) PFN_vk##n n;
    DEV_FNS(X)
#undef X
    struct { VkQueue q; uint32_t family; } queues[32]; int n_queues;
    Swap *swaps; struct Dev *next;
} Dev;

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static Inst *insts; static Dev *devs;
static int sock = -1; static int64_t tried_at; static Swap *told; static uint64_t gens;

static int64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000LL + t.tv_nsec; }
static Inst *inst_of(void *key) { for (Inst *i = insts; i; i = i->next) if (i->key == key) return i; return NULL; }
static Dev *dev_of(void *key) { for (Dev *d = devs; d; d = d->next) if (d->key == key) return d; return NULL; }
static Dev *dev_locked(void *key) { pthread_mutex_lock(&lock); Dev *d = dev_of(key); pthread_mutex_unlock(&lock); return d; }

// ---------- the socket ----------

static void hang_up(void) { if (sock >= 0) close(sock); sock = -1; told = NULL; }

/// Connected to luch-kms: tried once a second at most, never waited for.
static int connected(void) {
    if (sock >= 0) return 1;
    int64_t t = now_ns();
    if (t - tried_at < 1000000000LL) return 0;
    tried_at = t;
    struct sockaddr_un a = { .sun_family = AF_UNIX };
    const char *name = getenv("LUCH_VKCAP_SOCKET"); // for a test beside a show
    int n = snprintf(a.sun_path + 1, sizeof a.sun_path - 1, "%s-%u", name ? name : "luch-vkcap", (unsigned)getuid());
    int s = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    if (s < 0) return 0;
    if (connect(s, (struct sockaddr *)&a, offsetof(struct sockaddr_un, sun_path) + 1 + n) != 0) { close(s); return 0; }
    sock = s; told = NULL;
    SAY("luch-kms is listening");
    return 1;
}

static int say(const VkcapMsg *m, const int *fds, int n) {
    char c[CMSG_SPACE(sizeof(int) * VKCAP_BUFFERS)] = {0};
    struct iovec io = { (void *)m, sizeof *m };
    struct msghdr h = { .msg_iov = &io, .msg_iovlen = 1 };
    if (n) {
        h.msg_control = c; h.msg_controllen = CMSG_SPACE(sizeof(int) * n);
        struct cmsghdr *x = CMSG_FIRSTHDR(&h);
        x->cmsg_level = SOL_SOCKET; x->cmsg_type = SCM_RIGHTS; x->cmsg_len = CMSG_LEN(sizeof(int) * n);
        memcpy(CMSG_DATA(x), fds, sizeof(int) * n);
    }
    if (sendmsg(sock, &h, MSG_NOSIGNAL | MSG_DONTWAIT) == (ssize_t)sizeof *m) return 0;
    if (errno != EAGAIN) hang_up();
    return -1;
}

static void hear(Swap *s) {
    VkcapMsg m;
    for (;;) {
        ssize_t n = sock < 0 ? 0 : recv(sock, &m, sizeof m, MSG_DONTWAIT);
        if (n == (ssize_t)sizeof m) {
            if (m.type == VKCAP_RELEASE && m.gen == s->gen && m.index < VKCAP_BUFFERS) s->buf[m.index].taken = 0;
            continue;
        }
        if (n == 0 || (n < 0 && errno != EAGAIN)) hang_up();
        return;
    }
}

// ---------- the shared buffers ----------

static uint32_t fourcc_of(VkFormat f) {
    switch (f) {
    case VK_FORMAT_B8G8R8A8_UNORM: case VK_FORMAT_B8G8R8A8_SRGB: return DRM_FORMAT_XRGB8888;
    case VK_FORMAT_R8G8B8A8_UNORM: case VK_FORMAT_R8G8B8A8_SRGB: return DRM_FORMAT_XBGR8888;
    case VK_FORMAT_A8B8G8R8_UNORM_PACK32: case VK_FORMAT_A8B8G8R8_SRGB_PACK32: return DRM_FORMAT_XBGR8888;
    case VK_FORMAT_A2B10G10R10_UNORM_PACK32: return DRM_FORMAT_XBGR2101010;
    case VK_FORMAT_A2R10G10B10_UNORM_PACK32: return DRM_FORMAT_XRGB2101010;
    case VK_FORMAT_R16G16B16A16_SFLOAT: return DRM_FORMAT_XBGR16161616F;
    default: return 0;
    }
}

/// VKCAP_SDR, VKCAP_PQ, VKCAP_LINEAR, or -1 for a colour space luch-kms does not read.
static int colour_of(VkColorSpaceKHR c, VkFormat f) {
    if (c == VK_COLOR_SPACE_EXTENDED_SRGB_LINEAR_EXT) return f == VK_FORMAT_R16G16B16A16_SFLOAT ? VKCAP_LINEAR : -1;
    if (f == VK_FORMAT_R16G16B16A16_SFLOAT) return -1;
    if (c == VK_COLOR_SPACE_HDR10_ST2084_EXT) return f == VK_FORMAT_A2B10G10R10_UNORM_PACK32 || f == VK_FORMAT_A2R10G10B10_UNORM_PACK32 ? VKCAP_PQ : -1;
    return c == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR ? VKCAP_SDR : -1;
}

/// AMD's compressed layouts, which its video encoder cannot read (AMD_FMT_MOD's DCC bit).
static int compressed(uint64_t mod) { return (mod >> 56) == 0x02 && ((mod >> 13) & 1); }

static void drop_bufs(Dev *d, Swap *s) {
    for (int i = 0; i < VKCAP_BUFFERS; i++) {
        Buf *b = &s->buf[i];
        if (b->submitted) d->WaitForFences(d->h, 1, &b->fence, VK_TRUE, 1000000000ull);
        if (b->img) d->DestroyImage(d->h, b->img, NULL);
        if (b->mem) d->FreeMemory(d->h, b->mem, NULL);
        if (b->pool) d->DestroyCommandPool(d->h, b->pool, NULL);
        if (b->fence) d->DestroyFence(d->h, b->fence, NULL);
        if (b->done) d->DestroySemaphore(d->h, b->done, NULL);
        if (b->fd > 0) close(b->fd);
        memset(b, 0, sizeof *b);
    }
    for (uint32_t i = 0; i < s->n; i++) if (s->present[i]) { d->DestroySemaphore(d->h, s->present[i], NULL); s->present[i] = 0; }
    s->have = 0;
    if (told == s) told = NULL;
}

static int make_bufs(Dev *d, Swap *s, uint32_t family) {
    PFN_vkGetInstanceProcAddr gipa = d->inst->gipa;
    PFN_vkGetPhysicalDeviceFormatProperties2 fp = (void *)gipa(d->inst->h, "vkGetPhysicalDeviceFormatProperties2");
    PFN_vkGetPhysicalDeviceMemoryProperties mp = (void *)gipa(d->inst->h, "vkGetPhysicalDeviceMemoryProperties");
    if (!fp || !mp) return -1;
    VkDrmFormatModifierPropertiesEXT mods[64];
    VkDrmFormatModifierPropertiesListEXT ml = { VK_STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT, NULL, 64, mods };
    VkFormatProperties2 p = { VK_STRUCTURE_TYPE_FORMAT_PROPERTIES_2, &ml, {0} };
    fp(d->phys, s->format, &p);
    uint64_t want[64]; uint32_t n = 0;
    for (int linear = 0; linear < 2 && !n; linear++)
        for (uint32_t i = 0; i < ml.drmFormatModifierCount; i++)
            if (mods[i].drmFormatModifierPlaneCount == 1 && !compressed(mods[i].drmFormatModifier) &&
                (mods[i].drmFormatModifier == DRM_FORMAT_MOD_LINEAR) == linear &&
                (mods[i].drmFormatModifierTilingFeatures & VK_FORMAT_FEATURE_TRANSFER_DST_BIT))
                want[n++] = mods[i].drmFormatModifier;
    if (!n) { SAY("no shareable layout for format %d", s->format); return -1; }
    for (int i = 0; i < VKCAP_BUFFERS; i++) {
        Buf *b = &s->buf[i];
        VkImageDrmFormatModifierListCreateInfoEXT li = { VK_STRUCTURE_TYPE_IMAGE_DRM_FORMAT_MODIFIER_LIST_CREATE_INFO_EXT, NULL, n, want };
        VkExternalMemoryImageCreateInfo ei = { VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO, &li, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT };
        VkImageCreateInfo ci = { VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, &ei, 0, VK_IMAGE_TYPE_2D, s->format, { s->w, s->h_px, 1 }, 1, 1,
            VK_SAMPLE_COUNT_1_BIT, VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT, VK_IMAGE_USAGE_TRANSFER_DST_BIT, VK_SHARING_MODE_EXCLUSIVE, 0, NULL, VK_IMAGE_LAYOUT_UNDEFINED };
        if (d->CreateImage(d->h, &ci, NULL, &b->img)) return -1;
        VkMemoryRequirements r; d->GetImageMemoryRequirements(d->h, b->img, &r);
        VkPhysicalDeviceMemoryProperties m; mp(d->phys, &m);
        uint32_t type = UINT32_MAX;
        for (uint32_t t = 0; t < m.memoryTypeCount && type == UINT32_MAX; t++)
            if ((r.memoryTypeBits >> t & 1) && (m.memoryTypes[t].propertyFlags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)) type = t;
        if (type == UINT32_MAX) return -1;
        VkMemoryDedicatedAllocateInfo di = { VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, NULL, b->img, VK_NULL_HANDLE };
        VkExportMemoryAllocateInfo xi = { VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO, &di, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT };
        VkMemoryAllocateInfo ai = { VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &xi, r.size, type };
        if (d->AllocateMemory(d->h, &ai, NULL, &b->mem) || d->BindImageMemory(d->h, b->img, b->mem, 0)) return -1;
        VkMemoryGetFdInfoKHR gi = { VK_STRUCTURE_TYPE_MEMORY_GET_FD_INFO_KHR, NULL, b->mem, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT };
        if (d->GetMemoryFdKHR(d->h, &gi, &b->fd)) return -1;
        VkImageDrmFormatModifierPropertiesEXT mo = { VK_STRUCTURE_TYPE_IMAGE_DRM_FORMAT_MODIFIER_PROPERTIES_EXT, NULL, 0 };
        if (d->GetImageDrmFormatModifierPropertiesEXT(d->h, b->img, &mo)) return -1;
        s->modifier = mo.drmFormatModifier;
        VkImageSubresource sr = { VK_IMAGE_ASPECT_MEMORY_PLANE_0_BIT_EXT, 0, 0 }; VkSubresourceLayout la;
        d->GetImageSubresourceLayout(d->h, b->img, &sr, &la);
        s->offset[i] = la.offset; s->pitch[i] = la.rowPitch;
        VkCommandPoolCreateInfo pi = { VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, NULL, VK_COMMAND_POOL_CREATE_TRANSIENT_BIT, family };
        if (d->CreateCommandPool(d->h, &pi, NULL, &b->pool)) return -1;
        VkCommandBufferAllocateInfo bi = { VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, NULL, b->pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1 };
        if (d->AllocateCommandBuffers(d->h, &bi, &b->cmd)) return -1;
        if (d->set_loader) d->set_loader(d->h, b->cmd); else *(void **)b->cmd = d->key;
        VkFenceCreateInfo fi = { VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, NULL, 0 };
        VkExportSemaphoreCreateInfo xs = { VK_STRUCTURE_TYPE_EXPORT_SEMAPHORE_CREATE_INFO, NULL, VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT };
        VkSemaphoreCreateInfo si = { VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, &xs, 0 };
        if (d->CreateFence(d->h, &fi, NULL, &b->fence) || d->CreateSemaphore(d->h, &si, NULL, &b->done)) return -1;
    }
    VkSemaphoreCreateInfo si = { VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, NULL, 0 };
    for (uint32_t i = 0; i < s->n; i++) if (d->CreateSemaphore(d->h, &si, NULL, &s->present[i])) return -1;
    s->family = family; s->gen = ((uint64_t)getpid() << 32) | ++gens; s->have = 1;
    SAY("%ux%u, format %d, %s, modifier 0x%llx", s->w, s->h_px, s->format, s->colour == VKCAP_SDR ? "SDR" : "HDR", (unsigned long long)s->modifier);
    return 0;
}

/// The frame copied and handed over; the semaphore the present then waits for, or 0 to present as asked.
static VkSemaphore capture(Dev *d, Swap *s, VkQueue q, const VkPresentInfoKHR *pi) {
    int family = -1;
    for (int i = 0; i < d->n_queues; i++) if (d->queues[i].q == q) family = d->queues[i].family;
    uint32_t image = pi->pImageIndices[0];
    if (!d->able || !s->readable || s->broken || family < 0 || image >= s->n || pi->waitSemaphoreCount > 16) return 0;
    int64_t t = now_ns();
    if (!connected()) return 0;
    if (s->have && s->family != (uint32_t)family) drop_bufs(d, s);
    if (!s->have && make_bufs(d, s, family)) { drop_bufs(d, s); s->broken = 1; SAY("cannot share this game's frames"); return 0; }
    hear(s);
    if (sock < 0) return 0;
    if (told != s) {
        VkcapMsg m = { .type = VKCAP_BUFS, .w = s->w, .h = s->h_px, .fourcc = fourcc_of(s->format), .count = VKCAP_BUFFERS, .modifier = s->modifier, .gen = s->gen, .colour = s->colour };
        const char *app = getenv("SteamAppId");
        m.app = app ? strtoul(app, NULL, 10) : 0;
        const char *on = getenv("DISPLAY"); // ":1", where the game's pointer is
        if (on && on[0] == ':' && on[1] >= '0' && on[1] <= '9') m.display = strtoul(on + 1, NULL, 10) + 1;
        int fds[VKCAP_BUFFERS];
        for (int i = 0; i < VKCAP_BUFFERS; i++) { fds[i] = s->buf[i].fd; m.offset[i] = s->offset[i]; m.pitch[i] = s->pitch[i]; s->buf[i].taken = 0; }
        if (say(&m, fds, VKCAP_BUFFERS)) return 0;
        told = s;
    }
    Buf *b = NULL; int at = 0;
    for (; at < VKCAP_BUFFERS; at++) {
        Buf *x = &s->buf[at];
        if (!x->taken && (!x->submitted || d->GetFenceStatus(d->h, x->fence) == VK_SUCCESS)) { b = x; break; }
    }
    if (!b) return 0;
    if (b->submitted) { d->ResetFences(d->h, 1, &b->fence); b->submitted = 0; }
    d->ResetCommandPool(d->h, b->pool, 0);
    VkCommandBufferBeginInfo bi = { VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, NULL, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, NULL };
    if (d->BeginCommandBuffer(b->cmd, &bi)) return 0;
    VkImageSubresourceRange all = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 };
    VkImageMemoryBarrier in[2] = {
        { VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, NULL, VK_ACCESS_MEMORY_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
          VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_QUEUE_FAMILY_IGNORED, VK_QUEUE_FAMILY_IGNORED, s->img[image], all },
        { VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, NULL, 0, VK_ACCESS_TRANSFER_WRITE_BIT, VK_IMAGE_LAYOUT_UNDEFINED,
          VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_QUEUE_FAMILY_IGNORED, VK_QUEUE_FAMILY_IGNORED, b->img, all } };
    d->CmdPipelineBarrier(b->cmd, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 2, in);
    VkImageSubresourceLayers one = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 };
    VkImageCopy c = { one, {0, 0, 0}, one, {0, 0, 0}, { s->w, s->h_px, 1 } };
    d->CmdCopyImage(b->cmd, s->img[image], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, b->img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &c);
    VkImageMemoryBarrier out[2] = {
        { VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, NULL, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_MEMORY_READ_BIT, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
          VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_QUEUE_FAMILY_IGNORED, VK_QUEUE_FAMILY_IGNORED, s->img[image], all },
        { VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, NULL, VK_ACCESS_TRANSFER_WRITE_BIT, 0, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
          VK_IMAGE_LAYOUT_GENERAL, family, VK_QUEUE_FAMILY_EXTERNAL, b->img, all } };
    d->CmdPipelineBarrier(b->cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, NULL, 0, NULL, 2, out);
    if (d->EndCommandBuffer(b->cmd)) return 0;
    VkPipelineStageFlags stages[16]; for (int i = 0; i < 16; i++) stages[i] = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    VkSemaphore signal[2] = { b->done, s->present[image] };
    VkSubmitInfo su = { VK_STRUCTURE_TYPE_SUBMIT_INFO, NULL, pi->waitSemaphoreCount, pi->pWaitSemaphores, stages, 1, &b->cmd, 2, signal };
    VkResult r = d->QueueSubmit(q, 1, &su, b->fence);
    if (r) { s->broken = 1; SAY("the copy was refused (%d)", r); return 0; }
    b->submitted = 1;
    int fd = -1;
    VkSemaphoreGetFdInfoKHR gi = { VK_STRUCTURE_TYPE_SEMAPHORE_GET_FD_INFO_KHR, NULL, b->done, VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT };
    if (d->GetSemaphoreFdKHR(d->h, &gi, &fd) == VK_SUCCESS) {
        VkcapMsg m = { .type = VKCAP_FRAME, .index = at, .gen = s->gen, .nits = s->nits, .present_ns = t };
        if (say(&m, &fd, fd >= 0) == 0) b->taken = 1; // -1: signalled already
        if (fd >= 0) close(fd);
    }
    return s->present[image];
}

// ---------- the calls on the way ----------

static VKAPI_ATTR VkResult VKAPI_CALL QueuePresentKHR(VkQueue q, const VkPresentInfoKHR *pi) {
    pthread_mutex_lock(&lock);
    Dev *d = dev_of(KEY(q));
    VkSemaphore wait = 0;
    if (pi->swapchainCount == 1)
        for (Swap *s = d->swaps; s; s = s->next) if (s->h == pi->pSwapchains[0]) wait = capture(d, s, q, pi);
    pthread_mutex_unlock(&lock);
    VkPresentInfoKHR p = *pi;
    if (wait) { p.waitSemaphoreCount = 1; p.pWaitSemaphores = &wait; }
    return d->QueuePresentKHR(q, &p);
}

static VKAPI_ATTR VkResult VKAPI_CALL CreateSwapchainKHR(VkDevice dev, const VkSwapchainCreateInfoKHR *ci, const VkAllocationCallbacks *a, VkSwapchainKHR *out) {
    Dev *d = dev_locked(KEY(dev));
    VkSwapchainCreateInfoKHR c = *ci;
    int colour = colour_of(ci->imageColorSpace, ci->imageFormat);
    int plain = fourcc_of(ci->imageFormat) && ci->imageArrayLayers == 1 && colour >= 0;
    if (d->able && plain) c.imageUsage |= VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    VkResult r = d->CreateSwapchainKHR(dev, &c, a, out);
    if (r != VK_SUCCESS && c.imageUsage != ci->imageUsage) { plain = 0; r = d->CreateSwapchainKHR(dev, ci, a, out); }
    if (r != VK_SUCCESS || !d->able) return r;
    Swap *s = calloc(1, sizeof *s);
    s->h = *out; s->format = ci->imageFormat; s->colour = colour; s->w = ci->imageExtent.width; s->h_px = ci->imageExtent.height; s->n = MAX_IMAGES;
    s->readable = plain && d->GetSwapchainImagesKHR(dev, *out, &s->n, s->img) == VK_SUCCESS;
    if (!s->readable) SAY("a swapchain of format %d, colour space %d, is not captured", ci->imageFormat, ci->imageColorSpace);
    pthread_mutex_lock(&lock); s->next = d->swaps; d->swaps = s; pthread_mutex_unlock(&lock);
    return r;
}

static VKAPI_ATTR void VKAPI_CALL DestroySwapchainKHR(VkDevice dev, VkSwapchainKHR h, const VkAllocationCallbacks *a) {
    pthread_mutex_lock(&lock);
    Dev *d = dev_of(KEY(dev));
    for (Swap **p = &d->swaps; *p; p = &(*p)->next) if ((*p)->h == h && h) {
        Swap *s = *p; *p = s->next; drop_bufs(d, s); free(s); break;
    }
    pthread_mutex_unlock(&lock);
    d->DestroySwapchainKHR(dev, h, a);
}

static VKAPI_ATTR void VKAPI_CALL SetHdrMetadataEXT(VkDevice dev, uint32_t n, const VkSwapchainKHR *h, const VkHdrMetadataEXT *m) {
    pthread_mutex_lock(&lock);
    Dev *d = dev_of(KEY(dev));
    for (uint32_t i = 0; i < n; i++) for (Swap *s = d->swaps; s; s = s->next) if (s->h == h[i]) {
        float most = m[i].maxContentLightLevel > 0 ? m[i].maxContentLightLevel : m[i].maxLuminance;
        s->nits = most > 0 && most <= 10000 ? (uint32_t)most : 0;
    }
    pthread_mutex_unlock(&lock);
    d->SetHdrMetadataEXT(dev, n, h, m);
}

static void keep_queue(Dev *d, VkQueue q, uint32_t family) {
    pthread_mutex_lock(&lock);
    int seen = !q;
    for (int i = 0; i < d->n_queues; i++) seen |= d->queues[i].q == q;
    if (!seen && d->n_queues < 32) { d->queues[d->n_queues].q = q; d->queues[d->n_queues++].family = family; }
    pthread_mutex_unlock(&lock);
}
static VKAPI_ATTR void VKAPI_CALL GetDeviceQueue(VkDevice dev, uint32_t f, uint32_t i, VkQueue *q) {
    Dev *d = dev_locked(KEY(dev)); d->GetDeviceQueue(dev, f, i, q); keep_queue(d, *q, f);
}
static VKAPI_ATTR void VKAPI_CALL GetDeviceQueue2(VkDevice dev, const VkDeviceQueueInfo2 *i, VkQueue *q) {
    Dev *d = dev_locked(KEY(dev)); d->GetDeviceQueue2(dev, i, q); keep_queue(d, *q, i->queueFamilyIndex);
}

static VKAPI_ATTR void VKAPI_CALL DestroyDevice(VkDevice dev, const VkAllocationCallbacks *a) {
    if (!dev) return;
    pthread_mutex_lock(&lock);
    Dev *d = NULL;
    for (Dev **p = &devs; *p; p = &(*p)->next) if ((*p)->key == KEY(dev)) { d = *p; *p = d->next; break; }
    if (d) while (d->swaps) { Swap *s = d->swaps; d->swaps = s->next; drop_bufs(d, s); free(s); }
    pthread_mutex_unlock(&lock);
    if (d) { d->DestroyDevice(dev, a); free(d); }
}

static VkLayerInstanceCreateInfo *inst_chain(const VkInstanceCreateInfo *ci) {
    VkLayerInstanceCreateInfo *l = (void *)ci->pNext;
    while (l && !(l->sType == VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO && l->function == VK_LAYER_LINK_INFO)) l = (void *)l->pNext;
    return l;
}
static VkLayerDeviceCreateInfo *dev_chain(const VkDeviceCreateInfo *ci, VkLayerFunction f) {
    VkLayerDeviceCreateInfo *l = (void *)ci->pNext;
    while (l && !(l->sType == VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO && l->function == f)) l = (void *)l->pNext;
    return l;
}

static VKAPI_ATTR VkResult VKAPI_CALL CreateInstance(const VkInstanceCreateInfo *ci, const VkAllocationCallbacks *a, VkInstance *out) {
    VkLayerInstanceCreateInfo *l = inst_chain(ci);
    if (!l) return VK_ERROR_INITIALIZATION_FAILED;
    PFN_vkGetInstanceProcAddr gipa = l->u.pLayerInfo->pfnNextGetInstanceProcAddr;
    l->u.pLayerInfo = l->u.pLayerInfo->pNext;
    VkResult r = ((PFN_vkCreateInstance)gipa(NULL, "vkCreateInstance"))(ci, a, out);
    if (r != VK_SUCCESS) return r;
    Inst *i = calloc(1, sizeof *i); i->key = KEY(*out); i->h = *out; i->gipa = gipa;
    pthread_mutex_lock(&lock); i->next = insts; insts = i; pthread_mutex_unlock(&lock);
    return r;
}
static VKAPI_ATTR void VKAPI_CALL DestroyInstance(VkInstance h, const VkAllocationCallbacks *a) {
    if (!h) return;
    pthread_mutex_lock(&lock);
    Inst *i = NULL;
    for (Inst **p = &insts; *p; p = &(*p)->next) if ((*p)->key == KEY(h)) { i = *p; *p = i->next; break; }
    pthread_mutex_unlock(&lock);
    if (i) { ((PFN_vkDestroyInstance)i->gipa(h, "vkDestroyInstance"))(h, a); free(i); }
}

static VKAPI_ATTR VkResult VKAPI_CALL CreateDevice(VkPhysicalDevice phys, const VkDeviceCreateInfo *ci, const VkAllocationCallbacks *a, VkDevice *out) {
    pthread_mutex_lock(&lock); Inst *inst = inst_of(KEY(phys)); pthread_mutex_unlock(&lock);
    VkLayerDeviceCreateInfo *l = dev_chain(ci, VK_LAYER_LINK_INFO), *ld = dev_chain(ci, VK_LOADER_DATA_CALLBACK);
    if (!inst || !l) return VK_ERROR_INITIALIZATION_FAILED;
    PFN_vkGetInstanceProcAddr gipa = l->u.pLayerInfo->pfnNextGetInstanceProcAddr;
    PFN_vkGetDeviceProcAddr gdpa = l->u.pLayerInfo->pfnNextGetDeviceProcAddr;
    PFN_vkCreateDevice create = (PFN_vkCreateDevice)gipa(inst->h, "vkCreateDevice");
    VkLayerDeviceLink *link = l->u.pLayerInfo; l->u.pLayerInfo = link->pNext;
    // What sharing a frame needs, added to what the game asked for where the driver has it all.
    static const char *const need[] = { VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME, VK_EXT_EXTERNAL_MEMORY_DMA_BUF_EXTENSION_NAME,
        VK_EXT_IMAGE_DRM_FORMAT_MODIFIER_EXTENSION_NAME, VK_KHR_EXTERNAL_SEMAPHORE_FD_EXTENSION_NAME, VK_KHR_IMAGE_FORMAT_LIST_EXTENSION_NAME };
    const uint32_t n_need = sizeof need / sizeof *need;
    PFN_vkEnumerateDeviceExtensionProperties en = (void *)inst->gipa(inst->h, "vkEnumerateDeviceExtensionProperties");
    uint32_t n = 0, have = 0; VkExtensionProperties *ex = NULL;
    if (en && en(phys, NULL, &n, NULL) == VK_SUCCESS && (ex = calloc(n, sizeof *ex))) en(phys, NULL, &n, ex);
    for (uint32_t i = 0; ex && i < n_need; i++) for (uint32_t k = 0; k < n; k++) if (!strcmp(need[i], ex[k].extensionName)) { have++; break; }
    free(ex);
    int able = have == n_need;
    VkDeviceCreateInfo c = *ci;
    const char **names = calloc(ci->enabledExtensionCount + n_need, sizeof *names);
    uint32_t m = 0;
    for (; m < ci->enabledExtensionCount; m++) names[m] = ci->ppEnabledExtensionNames[m];
    for (uint32_t i = 0; able && i < n_need; i++) {
        int there = 0;
        for (uint32_t k = 0; k < m; k++) there |= !strcmp(names[k], need[i]);
        if (!there) names[m++] = need[i];
    }
    c.enabledExtensionCount = m; c.ppEnabledExtensionNames = names;
    VkResult r = create(phys, &c, a, out);
    if (r != VK_SUCCESS && able) { able = 0; l->u.pLayerInfo = link->pNext; r = create(phys, ci, a, out); }
    free(names);
    if (r != VK_SUCCESS) return r;
    Dev *d = calloc(1, sizeof *d);
    d->key = KEY(*out); d->h = *out; d->phys = phys; d->inst = inst; d->gdpa = gdpa; d->set_loader = ld ? ld->u.pfnSetDeviceLoaderData : NULL;
#define X(f) d->f = (PFN_vk##f)gdpa(*out, "vk" #f);
    DEV_FNS(X)
#undef X
    d->able = able && d->GetMemoryFdKHR && d->GetSemaphoreFdKHR && d->GetImageDrmFormatModifierPropertiesEXT && d->QueuePresentKHR;
    if (!d->able) SAY("this driver cannot share a game's frames");
    pthread_mutex_lock(&lock); d->next = devs; devs = d; pthread_mutex_unlock(&lock);
    return r;
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL get_device_proc(VkDevice dev, const char *name);
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL get_instance_proc(VkInstance h, const char *name);

static PFN_vkVoidFunction ours(const char *name, int device_only) {
#define F(n) if (!strcmp(name, "vk" #n)) return (PFN_vkVoidFunction)n;
    F(DestroyDevice) F(GetDeviceQueue) F(GetDeviceQueue2) F(CreateSwapchainKHR) F(DestroySwapchainKHR) F(QueuePresentKHR) F(SetHdrMetadataEXT)
    if (!strcmp(name, "vkGetDeviceProcAddr")) return (PFN_vkVoidFunction)get_device_proc;
    if (device_only) return NULL;
    F(CreateInstance) F(DestroyInstance) F(CreateDevice)
#undef F
    if (!strcmp(name, "vkGetInstanceProcAddr")) return (PFN_vkVoidFunction)get_instance_proc;
    return NULL;
}
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL get_device_proc(VkDevice dev, const char *name) {
    Dev *d = dev_locked(KEY(dev));
    PFN_vkVoidFunction next = d ? d->gdpa(dev, name) : NULL, f = ours(name, 1);
    return f && next ? f : next; // an extension the game did not turn on stays unknown to it
}
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL get_instance_proc(VkInstance h, const char *name) {
    PFN_vkVoidFunction f = ours(name, 0);
    if (f) return f;
    if (!h) return NULL;
    pthread_mutex_lock(&lock); Inst *i = inst_of(KEY(h)); pthread_mutex_unlock(&lock);
    return i ? i->gipa(h, name) : NULL;
}

EXPORT VKAPI_ATTR VkResult VKAPI_CALL vkNegotiateLoaderLayerInterfaceVersion(VkNegotiateLayerInterface *v) {
    if (v->loaderLayerInterfaceVersion < 2) return VK_ERROR_INITIALIZATION_FAILED;
    v->loaderLayerInterfaceVersion = 2;
    v->pfnGetInstanceProcAddr = get_instance_proc; v->pfnGetDeviceProcAddr = get_device_proc; v->pfnGetPhysicalDeviceProcAddr = NULL;
    return VK_SUCCESS;
}
