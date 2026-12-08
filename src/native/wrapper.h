#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/hwcontext_drm.h>
#include <linux/cec.h>

/* Bookworm's older UAPI headers predate CEC connector discovery. Keep the
 * ioctl payload layout available at build time; older kernels report the
 * capability as unavailable when the ioctl is attempted. */
#ifndef CEC_CONNECTOR_TYPE_DRM
#define CEC_CONNECTOR_TYPE_NO_CONNECTOR 0
#define CEC_CONNECTOR_TYPE_DRM 1
struct cec_drm_connector_info {
    __u32 card_no;
    __u32 connector_id;
};
struct cec_connector_info {
    __u32 type;
    union {
        struct cec_drm_connector_info drm;
        __u32 raw[16];
    };
};
#endif

/* libswscale is used to downscale oversized software-decoded frames before KMS scanout. */
#include <libswscale/swscale.h>
