use alloy_preimages_core::{
    Image, Preimage, PreimageEntry, PreimageEntryRef, PreimagesProvider, PreimagesWriter,
};

use crate::{KeyLen, PreimagesDbRO, PreimagesDbRW, PreimagesDbRead, PreimagesDbWrite, ValidKeyLen};

macro_rules! impl_provider {
    ($ty:ident) => {
        impl<const N: usize> PreimagesProvider for $ty<N>
        where
            KeyLen<N>: ValidKeyLen,
        {
            type Error = crate::Error;

            #[inline]
            fn nearest_lower_preimage(
                &self,
                image: &Image,
            ) -> Result<Option<PreimageEntry>, Self::Error> {
                Ok(PreimagesDbRead::nearest_lower(self, image)?
                    .map(PreimageEntry::from_parts_unchecked))
            }

            #[inline]
            fn nearest_upper_preimage(
                &self,
                image: &Image,
            ) -> Result<Option<PreimageEntry>, Self::Error> {
                Ok(PreimagesDbRead::nearest_upper(self, image)?
                    .map(PreimageEntry::from_parts_unchecked))
            }

            #[inline]
            fn exact_preimage(&self, image: &Image) -> Result<Option<Preimage>, Self::Error> {
                PreimagesDbRead::get(self, image)
            }

            #[inline]
            fn is_empty(&self) -> Result<bool, Self::Error> {
                PreimagesDbRead::is_empty(self)
            }
        }
    };
}

impl_provider!(PreimagesDbRO);
impl_provider!(PreimagesDbRW);

impl<const N: usize> PreimagesWriter for PreimagesDbRW<N>
where
    KeyLen<N>: ValidKeyLen,
{
    type Error = crate::Error;

    #[inline]
    fn write_preimages<'a>(
        &self,
        preimages: impl IntoIterator<Item = impl Into<PreimageEntryRef<'a>>>,
    ) -> Result<(), Self::Error> {
        PreimagesDbWrite::insert_batch(
            self,
            preimages.into_iter().map(|entry| {
                let entry = entry.into();
                (entry.image_ref(), entry.preimage().as_ref())
            }),
        )
        .map(|_| ())
    }
}
