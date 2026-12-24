// The encoder converts RGB itself: AMD's video engine reads a game's RGB buffer and makes the NV12 or P010 it encodes
// (VCN's EFC), with no pass of ours on the GPU the game is busy with. Mesa does it for a VAProcPipelineParameterBuffer in
// the encoder's own context (since 25.3), the RGB surface being the picture's target; FFmpeg's encoders have no way to
// ask for it, so their vaBeginPicture is ours here: it begins the RGB picture and adds the conversion.
// Only a buffer without DCC, of the encoder's size, not turned, nothing over it. Included by kms.c.
// SPDX-License-Identifier: GPL-3.0-or-later
#include <va/va_backend.h>
#include <va/va_drmcommon.h>
#include <va/va_vpp.h>

static struct {
    VADisplay dpy; int on, hdr;       // on: this driver and chip convert in the encoder
    VASurfaceID src;                  // the RGB picture to encode next, VA_INVALID_ID for the NV12 one as it is
    int refused;                      // the driver took no conversion: the shader from now on
    VABufferID param;                 // of the picture before, freed at the next
    VAStatus (*begin)(VADriverContextP, VAContextID, VASurfaceID);
} efc = { .src = VA_INVALID_ID, .param = VA_INVALID_ID };

static VAStatus efc_begin(VADriverContextP d, VAContextID context, VASurfaceID to) {
    VASurfaceID from = efc.src;
    efc.src = VA_INVALID_ID;
    if (efc.param != VA_INVALID_ID) { d->vtable->vaDestroyBuffer(d, efc.param); efc.param = VA_INVALID_ID; }
    if (from == VA_INVALID_ID) return efc.begin(d, context, to);
    VAStatus s = efc.begin(d, context, from);
    if (s == VA_STATUS_SUCCESS) {
        VAProcPipelineParameterBuffer p = {
            .surface = from, .num_additional_outputs = 1, .additional_outputs = &to,
            .surface_color_standard = VAProcColorStandardExplicit, .output_color_standard = VAProcColorStandardExplicit,
        };
        p.input_color_properties.color_range = VA_SOURCE_RANGE_FULL;
        p.output_color_properties.color_range = VA_SOURCE_RANGE_REDUCED;
        p.input_color_properties.colour_primaries = p.output_color_properties.colour_primaries = efc.hdr ? 9 : 1;
        p.input_color_properties.transfer_characteristics = p.output_color_properties.transfer_characteristics = efc.hdr ? 16 : 1;
        p.input_color_properties.matrix_coefficients = 0;
        p.output_color_properties.matrix_coefficients = efc.hdr ? 9 : 1;
        s = d->vtable->vaCreateBuffer(d, context, VAProcPipelineParameterBufferType, sizeof p, 1, &p, &efc.param);
        // The driver keeps no pointer into the buffer but additional_outputs, read in this very call.
        if (s == VA_STATUS_SUCCESS) s = d->vtable->vaRenderPicture(d, context, &efc.param, 1);
    }
    if (s == VA_STATUS_SUCCESS) return s;
    fprintf(stderr, "luch-kms: the encoder does not convert RGB itself (VA status 0x%x): the shader does\n", s);
    efc.refused = 1;
    return efc.begin(d, context, to);
}

/// Whether `vendor` (vaQueryVendorString) is a Mesa and a chip whose encoder converts RGB: VCN 2 and later, not
/// Renoir's 2.2 (Mesa would quietly convert with a shader of its own then, behind the game's queue).
static int efc_known(const char *vendor) {
    static const char *const chips[] = { "navi", "vangogh", "rembrandt", "raphael", "mendocino", "phoenix", "strix", "hawk", "kraken", "gfx11", "gfx12" };
    int major = 0, minor = 0;
    const char *at = vendor ? strstr(vendor, "Mesa Gallium driver ") : NULL, *chip = vendor ? strstr(vendor, "radeonsi") : NULL;
    if (!at || !chip || sscanf(at + 20, "%d.%d", &major, &minor) != 2 || major * 100 + minor < 2503) return 0;
    for (size_t i = 0; i < sizeof chips / sizeof *chips; i++) if (strstr(chip, chips[i])) return 1;
    return 0;
}

/// Takes over the encoder's vaBeginPicture on a display that can; LUCH_KMS_EFC=0 leaves it.
static void efc_init(VADisplay dpy, int hdr) {
    const char *want = getenv("LUCH_KMS_EFC");
    efc.on = 0; efc.dpy = dpy; efc.hdr = hdr;
    if ((want && !strcmp(want, "0")) || !efc_known(vaQueryVendorString(dpy))) return;
    VADriverContextP d = ((VADisplayContextP)dpy)->pDriverContext;
    if (!d || !d->vtable || !d->vtable->vaBeginPicture) return;
    if (d->vtable->vaBeginPicture != efc_begin) { efc.begin = d->vtable->vaBeginPicture; d->vtable->vaBeginPicture = efc_begin; }
    efc.on = 1;
}

/// A game's buffer as a surface for the encoder, VA_INVALID_ID when the driver takes none.
static VASurfaceID efc_import(int fd, uint32_t fourcc, uint32_t w, uint32_t h, uint64_t mod, uint32_t offset, uint32_t pitch) {
    int ten = fourcc == DRM_FORMAT_XBGR2101010 || fourcc == DRM_FORMAT_XRGB2101010;
    uint32_t va = fourcc == DRM_FORMAT_XRGB8888 ? VA_FOURCC_BGRX : fourcc == DRM_FORMAT_XBGR8888 ? VA_FOURCC_RGBX
                : fourcc == DRM_FORMAT_XBGR2101010 ? VA_FOURCC_X2B10G10R10 : fourcc == DRM_FORMAT_XRGB2101010 ? VA_FOURCC_X2R10G10B10 : 0;
    if (!efc.on || efc.refused || !va) return VA_INVALID_ID;
    off_t size = lseek(fd, 0, SEEK_END);
    VADRMPRIMESurfaceDescriptor desc = { .fourcc = va, .width = w, .height = h, .num_objects = 1, .num_layers = 1 };
    desc.objects[0].fd = fd; desc.objects[0].size = size > 0 ? (uint32_t)size : pitch * h; desc.objects[0].drm_format_modifier = mod;
    desc.layers[0].drm_format = fourcc; desc.layers[0].num_planes = 1; desc.layers[0].offset[0] = offset; desc.layers[0].pitch[0] = pitch;
    VASurfaceAttrib a[2] = {
        { VASurfaceAttribMemoryType, VA_SURFACE_ATTRIB_SETTABLE, { VAGenericValueTypeInteger, { .i = VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2 } } },
        { VASurfaceAttribExternalBufferDescriptor, VA_SURFACE_ATTRIB_SETTABLE, { VAGenericValueTypePointer, { .p = &desc } } } };
    VASurfaceID s = VA_INVALID_ID;
    VAStatus r = vaCreateSurfaces(efc.dpy, ten ? VA_RT_FORMAT_RGB32_10 : VA_RT_FORMAT_RGB32, w, h, &s, 1, a, 2);
    if (r != VA_STATUS_SUCCESS) { fprintf(stderr, "luch-kms: the encoder takes no such RGB buffer (%s)\n", vaErrorStr(r)); return VA_INVALID_ID; }
    return s;
}
